# Ledger: all computers at once

One line per task: status, commit (by subject), test counts.

- Task 1 (summary and link manager): DONE, `feat(computers): overview summaries and links kept while watched`; `cargo test --lib computers::overview` 8 passed, `--test overview` 11 passed (5 runs), `--test computers_proxy` 18 passed; clippy and fmt clean.
