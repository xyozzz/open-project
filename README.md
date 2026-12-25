# Open Project

A Gantt chart editor for planning building projects, with 3D BIM features. Plan the work as tasks and links, join them to a building model, and watch the job being built day by day.

![Open Project showing a building schedule and its Gantt chart](docs/open-project.jpg)

> **Work in progress.** Open Project is still heavily in development. Expect bugs and missing features, and keep backups of any plans that matter.

## What it does

- **Gantt chart**: tasks, groups, links, calendars and deadlines, with the dates worked out for you
- **3D BIM**: opens IFC building models, joins their parts to tasks and plays the build in 3D
- **Tracking**: progress, baselines and a list of probable mistakes
- **People, costs and risk**: who is needed when, budgets, and how likely each finish date is
- **Other files**: Microsoft Project XML, CSV and PDF

## Running it

It's written in Rust and aimed at Linux and Windows. There are no ready-made downloads yet, so you need [Rust](https://rustup.rs) to build it:

```
git clone https://github.com/xyozzz/open-project
cd open-project/rust
cargo run --release
```

There's more about the code in [`rust/README.md`](rust/README.md).

## Licence

Open Project's own code is under the [MIT licence](LICENSE). The libraries and fonts it's built with keep their own licences, listed in [`THIRD-PARTY-LICENSES.txt`](THIRD-PARTY-LICENSES.txt).

Open Project is not connected to OpenProject (openproject.org) or Microsoft Project.
