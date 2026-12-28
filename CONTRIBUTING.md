# Contribute to Bircher

Thank you for your help. This page says how to send a change that the maintainer can accept.

## Before you start

- For a small fix, send a pull request.
- For a new function or a change of the design, open an issue first and describe what you want to do. This
  prevents work that does not fit the project.
- Read `docs/architecture.md` for the components and `docs/capture-protocol.md` for the contract between
  the capture sidecar and the core.

## Build

`README.md` has the requirements and the build commands. You need an Apple Silicon Mac.

## Checks

Run these commands before you send a pull request. Each one must pass.

```bash
swift test --package-path native/BircherCapture
```

```bash
pnpm test
```

```bash
pnpm build
```

```bash
cargo test --manifest-path src-tauri/Cargo.toml
```

```bash
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
```

GitHub runs the same commands on each pull request (`.github/workflows/checks.yml`), with Xcode 26.3 and
Rust 1.99.0. It also checks that each commit has a `Signed-off-by` line.

The tests that need a model, a device or much time have the `ignored` mark. `README.md` lists them in
"Verify". Run those that your change touches, and say in the pull request which ones you ran.

## Rules for a change

- One subject for each pull request.
- Add a test for each change of behaviour. A test calls the code as a user does and compares the result
  with a fixed value.
- If you change what the app does, change `README.md` and the documents in `docs/` in the same pull request.
- Write documents in simple English: short sentences, the active voice, one meaning for each word.
- Code comments follow the style of the file.
- Write the commit summary as an instruction, for example "Add the calendar event of a new meeting".

## Private data

Bircher holds private meetings. Do not put a real recording, a real transcript or a database file into an
issue, a pull request or the repository. Use the files in `fixtures/` or write a new synthetic one.

The repository holds no model files and no audio recordings of real people.

## Licence of your contribution

Bircher has the GNU Affero General Public License, version 3 only (`LICENSE`). When you send a contribution,
you give it to the project under that licence.

Add a `Signed-off-by` line to each commit (`git commit -s`). With that line you state that you agree with
the Developer Certificate of Origin, version 1.1 (https://developercertificate.org): you wrote the change,
or you have the right to send it under the licence of the project.

Code that you copy from another project must have a licence that is compatible with the AGPL version 3.
Name the source and its licence in the pull request.
