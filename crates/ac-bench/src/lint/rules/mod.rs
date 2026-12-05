//! The built-in rules.

pub mod catalog;
pub mod policy;
pub mod security;

use super::LintRule;

/// Every built-in rule, in id order.
pub fn all() -> Vec<Box<dyn LintRule>> {
    vec![
        Box::new(catalog::TokenTax),
        Box::new(catalog::TokenOutlier),
        Box::new(catalog::DescriptionLength),
        Box::new(catalog::ParamDescription),
        Box::new(catalog::Unconstrained),
        Box::new(catalog::Overlap),
        Box::new(catalog::ToolName),
        Box::new(catalog::InvalidSchema),
        Box::new(catalog::MutatingHints),
        Box::new(catalog::SchemaSize),
        Box::new(catalog::OutputSchema),
        Box::new(catalog::TooManyTools),
        Box::new(security::DescriptionInjection),
        Box::new(security::DescriptionUrls),
        Box::new(security::Shadowing),
        Box::new(security::UnpinnedSource),
        Box::new(policy::AllowsEverything),
        Box::new(policy::NoServerEntry),
        Box::new(policy::MonitorCommitted),
    ]
}

/// The rule with `id`.
pub fn by_id(id: &str) -> Option<Box<dyn LintRule>> {
    all().into_iter().find(|rule| rule.id() == id)
}
