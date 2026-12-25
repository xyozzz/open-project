# Open Project (Rust)

- `cargo run --release` starts the app. The aim is Linux and Windows.
- `cargo run --release -- my-job.oplan` opens a project file.
- `cargo test` runs every check.

What it does:

- **Plan**: tasks, groups, links, calendars, deadlines, and dates worked out for you.
- **Track**: progress, baselines to compare with, and a list of probable mistakes.
- **People and money**: who is needed when, fixing overloads, costs and budget.
- **Risk**: how likely each finish date is.
- **BIM**: opens IFC building models, joins their parts to tasks, and plays the build in 3D.
- **Work together**: share a copy, then pick which of a colleague's changes to bring in.
- **On site**: a page for a phone, to mark progress without internet.
- **Swap files**: Microsoft Project XML, CSV and PDF.

Where things are:

- `src/` is the app and its screens.
- `engine/` works out dates, costs and risk, and has no screens.
- `bim/` reads and draws building models.
- `cases/` holds example schedules with their expected results.
- `fixtures/` holds old project files that must always open, and other example files.

Project files (`.oplan`) are readable JSON.
