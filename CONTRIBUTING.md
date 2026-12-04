# Contributing

Work from [the backlog executor guide](backlog.md#0-executor-guide-read-all-of-0-before-the-first-task) and consult the linked sections of [the implementation plan](plan.md).

Use `<backlog key>: <summary>` for each commit. Run `git commit -s` to add the Developer Certificate of Origin sign-off.

Run `cargo xtask ci` before review. The `windows` and `linux` CI jobs are required under branch protection. The `macos` job is non-blocking.
