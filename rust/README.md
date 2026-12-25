# Open Project (Rust)

- `cargo run` starts the app. The aim is Linux and Windows.
- `cargo run -- my-job.oplan` opens a project file.
- `cargo test` runs every check.

`engine/` works out the dates and has no screens. `cases/` holds example schedules
with their expected results, and `fixtures/` holds old project files that must always open.

Project files (`.oplan`) are readable JSON.
