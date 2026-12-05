//! `sql_read_only(sql, dialect)` (plan §9.3.3): is this one read-only query?
//!
//! **This is defense in depth, not a security boundary.** A SQL parser can disagree with
//! the database about what a statement does (dialect extensions, functions with side
//! effects, server configuration). Give the MCP server a **read-only database role**;
//! this check only stops an agent from asking for obvious writes through a tool that
//! is meant to read.
//!
//! The rules: exactly one statement; a `Query`, or `EXPLAIN` without `ANALYZE` around a
//! `Query`; anywhere inside it, no data-modifying CTE or set-expression body, no
//! `SELECT … INTO`, no locking clause, and no call to a denylisted function. A parse
//! error is `false`.

use std::ops::ControlFlow;

use sqlparser::{
    ast::{Expr, ObjectName, Query, Select, SetExpr, Statement, TableFactor, Visit, Visitor},
    dialect::{
        Dialect, GenericDialect, MsSqlDialect, MySqlDialect, PostgreSqlDialect, SQLiteDialect,
    },
    parser::Parser,
};

/// Functions with side effects or that read the server's files.
const DENIED_FUNCTIONS: &[&str] = &[
    "pg_terminate_backend",
    "pg_cancel_backend",
    "pg_sleep",
    "lo_import",
    "lo_export",
    "dblink",
    "dblink_exec",
    "set_config",
    "nextval",
    "setval",
    "pg_read_file",
    "pg_read_binary_file",
    "pg_ls_dir",
    "pg_reload_conf",
    "pg_rotate_logfile",
    "query_to_xml",
];

/// Statements longer than this are not read-only (they are not parsed at all).
const MAX_SQL_BYTES: usize = 256 * 1024;

/// An unknown dialect name.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("unknown SQL dialect {0:?} (use postgres, mysql, sqlite, mssql or generic)")]
pub struct UnknownDialect(pub String);

fn dialect(name: &str) -> Result<Box<dyn Dialect>, UnknownDialect> {
    Ok(match name.to_ascii_lowercase().as_str() {
        "postgres" | "postgresql" => Box::new(PostgreSqlDialect {}),
        "mysql" => Box::new(MySqlDialect {}),
        "sqlite" => Box::new(SQLiteDialect {}),
        "mssql" => Box::new(MsSqlDialect {}),
        "generic" => Box::new(GenericDialect {}),
        _ => return Err(UnknownDialect(name.to_owned())),
    })
}

/// True when `sql` is a single read-only query in `dialect`.
pub fn sql_read_only(sql: &str, dialect_name: &str) -> Result<bool, UnknownDialect> {
    let dialect = dialect(dialect_name)?;
    if sql.len() > MAX_SQL_BYTES {
        return Ok(false);
    }
    let Ok(statements) = Parser::parse_sql(dialect.as_ref(), sql) else {
        return Ok(false);
    };
    let [statement] = statements.as_slice() else {
        return Ok(false);
    };
    let query = match statement {
        Statement::Query(_) => statement,
        Statement::Explain {
            analyze: false,
            statement: inner,
            ..
        } if matches!(**inner, Statement::Query(_)) => &**inner,
        _ => return Ok(false),
    };
    Ok(query.visit(&mut ReadOnly).is_continue())
}

/// Breaks on the first thing that isn't read-only.
struct ReadOnly;

fn last_name(name: &ObjectName) -> String {
    let text = name.to_string();
    let last = text.rsplit('.').next().unwrap_or_default();
    last.trim_matches(|c| c == '"' || c == '`' || c == '[' || c == ']')
        .to_ascii_lowercase()
}

fn denied(name: &ObjectName) -> bool {
    DENIED_FUNCTIONS.contains(&last_name(name).as_str())
}

impl Visitor for ReadOnly {
    type Break = ();

    fn pre_visit_statement(&mut self, statement: &Statement) -> ControlFlow<()> {
        match statement {
            Statement::Query(_) => ControlFlow::Continue(()),
            _ => ControlFlow::Break(()),
        }
    }

    fn pre_visit_query(&mut self, query: &Query) -> ControlFlow<()> {
        if !query.locks.is_empty() {
            return ControlFlow::Break(());
        }
        let ctes_ok = query.with.as_ref().is_none_or(|with| {
            with.cte_tables
                .iter()
                .all(|cte| reads_only(&cte.query.body))
        });
        if ctes_ok && reads_only(&query.body) {
            ControlFlow::Continue(())
        } else {
            ControlFlow::Break(())
        }
    }

    fn pre_visit_select(&mut self, select: &Select) -> ControlFlow<()> {
        if select.into.is_some() {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    }

    fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
        match expr {
            Expr::Function(function) if denied(&function.name) => ControlFlow::Break(()),
            _ => ControlFlow::Continue(()),
        }
    }

    fn pre_visit_table_factor(&mut self, factor: &TableFactor) -> ControlFlow<()> {
        match factor {
            TableFactor::Table {
                name,
                args: Some(_),
                ..
            }
            | TableFactor::Function { name, .. }
                if denied(name) =>
            {
                ControlFlow::Break(())
            }
            _ => ControlFlow::Continue(()),
        }
    }
}

/// A set-expression body that only reads.
fn reads_only(body: &SetExpr) -> bool {
    match body {
        SetExpr::Select(_) | SetExpr::Values(_) | SetExpr::Table(_) => true,
        SetExpr::Query(query) => {
            query.with.as_ref().is_none_or(|with| {
                with.cte_tables
                    .iter()
                    .all(|cte| reads_only(&cte.query.body))
            }) && reads_only(&query.body)
        }
        SetExpr::SetOperation { left, right, .. } => reads_only(left) && reads_only(right),
        _ => false,
    }
}
