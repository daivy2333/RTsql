# RTsql

[English](README.md) | [简体中文](README.zh-CN.md) | [Agent operations guide](rtsql-docs/SKILL.md)

RTsql is an embedded relational database written in Rust. It uses Tokio tasks for asynchronous I/O, stores each database in one main file, and provides a one-shot CLI for SQL execution and database management.

On 2026-10-28, Linux x86_64 `cargo build --locked --offline --release --bin rtsql` produced a release binary. That binary created a temporary database at a path containing `/`, then ran `CREATE TABLE t (id INT)`, `INSERT INTO t (id) VALUES (1)`, and `SELECT id FROM t`. The query output contained `{"columns":["id"],"rows":[[1]]}`. The same statements completed with a static `x86_64-unknown-linux-musl` binary built by `CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=/opt/musl/x86_64-linux-musl-cross/bin/x86_64-linux-musl-gcc cargo rustc --locked --offline --release --bin rtsql --target x86_64-unknown-linux-musl -- -C target-feature=+crt-static`. `ldd` reported `statically linked`. macOS was not run. The repository can cross-build static RISC-V 64 Linux (musl) binaries. It does not require a database server.

## Quick start

### Prerequisites

- A stable Rust toolchain with `cargo`
- `bash` and standard Unix user tools; `strip` is optional
- Git if you are cloning the repository

### Install from source

```bash
git clone git@github.com:daivy2333/RTsql.git
cd RTsql
./install.sh
source ~/.bashrc
rtsql --version
```

`install.sh` builds the release binary, installs it under `~/.local/bin`, installs completions for the current shell when available, and adds the installation directory to `~/.bashrc` when needed. It does not use `sudo` or invoke a separate downloader; Cargo may fetch declared Rust dependencies during the build.

Use another installation prefix or skip completions with:

```bash
./install.sh --prefix "$HOME/.local-rtsql"
./install.sh --prefix "$HOME/.local-rtsql" --no-completions
```

The prefix controls the binary location. Completion files remain in their standard per-user shell directories.

### Cross-build for RISC-V 64 Linux (musl)

On a Linux build host, RTsql can cross-compile a static RISC-V 64 binary and package it for deployment — the script never runs the RISC-V binary itself:

```bash
rustup target add riscv64gc-unknown-linux-musl
./build-riscv64-musl.sh
```

The target is fixed to `riscv64gc-unknown-linux-musl`; the build links with `riscv64-linux-musl-gcc` and enables `+crt-static`, so the result is a fully static RISC-V ELF with no dynamic interpreter dependency. Prerequisites (`cargo`, `rustup`, `riscv64-linux-musl-gcc`, and GNU `tar`) are checked up front: missing items are reported with install hints and the script stops — it never auto-installs, never uses `sudo`, never uploads anything, and never writes global Cargo configuration.

A successful run publishes into `dist/riscv64gc-unknown-linux-musl/`:

- `rtsql` — the stripped static binary
- `rtsql-v<version>-riscv64gc-unknown-linux-musl.tar.gz` — the binary plus both READMEs

Pass `--output-dir DIR` to publish under a different output root, and `--help` for the built-in reference. Copy the archive to the target device and deploy there. A cross-build is not runtime validation: version, CRUD, encryption, and recovery checks must be run on real RISC-V hardware, and this repository does not claim them from a cross-build alone.

### Create and query a database

```bash
rtsql new demo
rtsql demo "CREATE TABLE people (id INTEGER PRIMARY KEY, name TEXT, age INTEGER)"
rtsql --format table demo "INSERT INTO people VALUES (1, 'Ada', 36), (2, 'Lin', 41)"
rtsql --format table demo "SELECT id, name, age FROM people WHERE age >= 40"
rtsql schema demo
```

A bare database name is stored under `$RTSQL_HOME/db/<name>.db`; the default is `$HOME/.rtsql/db`. An argument containing `/` is used as a file path directly.

### Use an SQL transaction

Each CLI invocation is one-shot. Send `BEGIN`, the transaction statements, and `COMMIT` or `ROLLBACK` in the same SQL argument:

```bash
rtsql --format table demo "BEGIN; INSERT INTO people VALUES (3, 'Kai', 22); COMMIT;"
rtsql --format table demo "BEGIN; INSERT INTO people VALUES (4, 'Mira', 29); ROLLBACK;"
rtsql --format table demo "SELECT id, name FROM people ORDER BY id"
```

Without an explicit transaction, each statement in a semicolon-separated SQL string is committed separately. If the input ends with an active transaction, RTsql rolls it back and reports the rollback on stderr.

### Back up and restore

```bash
rtsql dump demo > demo.sql
rtsql new demo-restored
rtsql restore demo-restored demo.sql
rtsql --format table demo-restored "SELECT id, name, age FROM people ORDER BY id"
```

`dump` writes SQL text and does not encrypt that file. Protect the dump as you would any plaintext database export. `restore` requires an empty target database; pass `-` instead of a file path to read the dump from stdin.

A fidelity note for implicitly keyed tables: a table created without a declared primary key keys on its first column (the engine's established default), and `dump` — like `rtsql schema` and the session's `.schema` — renders `PRIMARY KEY` on that column when it is `INTEGER` (the keying is real; only the declaration was implicit). Because `restore` replays the rendered DDL, the restored copy's catalog records the key as declared: `explicit_primary_key` in `SELECT ... FROM __tables` reads `true` where the source database had `false`, and primary-key equality joins on such a table in the copy may use `SortMergeJoin` instead of the hash join — the result set is identical, and memory accounting runs higher than the hash join's. The deviation is confined to that catalog flag and the join plan: rows, constraint enforcement, and the rendered schema text round-trip unchanged (the `schema` / `.schema` output is byte-identical between source and copy), and one restore converges the state — further dump / restore cycles add no new deviation.

#### Backup boundaries and the database file family

Backups have two product paths: `rtsql backup <db> <dest>` produces a verified physical copy (below), and `dump` / `restore` produces a logical export. A database on disk is a family of three files derived from one name — `<db>.db`, `<db>.wal`, and `<db>.checkpoint` — and a file-level copy is only as safe as the state you copied.

`rtsql backup <db> <dest>` opens the source under the writer's exclusive lock, folds the WAL into the main file inside a write-quiesced window (in-flight statements finish first, new writes wait at the gate), copies the single `.db` byte for byte, and verifies the copy before reporting success. `<dest>` resolves like a database name: a bare name lands in the centralized storage directory (`$RTSQL_HOME/db/<name>.db`), a path containing `/` is used as is. An existing destination is refused, never overwritten. Verification is built in and there is no flag to skip it:

```bash
rtsql backup demo demo-backup          # bare dest -> $RTSQL_HOME/db/demo-backup.db
rtsql backup ~/data/demo.db ~/backups/demo.db
```

Verification runs in the same command: after the copy is written, RTsql opens it read-only through the same open-time checks as any database, runs the structural integrity scan (the `rtsql check` face), and compares every base table's row count against the sample taken inside the backup window (views are schema-only and are not counted). Success prints one line — `backup ok: <N> tables, <M> rows, integrity verified` — and exits `0`. An integrity error or a row-count difference exits `1` and names the finding or the mismatched table with both row counts. When verification fails, the source and the copy are left as they are: the failed copy stays on disk and a rerun is refused because the destination exists (delete it first). A source locked by another session (including a running `rtsql serve`) exits `4` after the busy-timeout budget; a wrong key exits `5`; encrypted sources take `--key` / `--password-file` / `RTSQL_KEY` for the backup and the copy verification alike.

Copying `<db>.db` alone is equivalent to a full backup **only after the writer closed cleanly** (one-shot commands checkpoint on close, so the WAL is already truncated). While a writer is still running, or after a crash, the main file holds only the checkpointed prefix: the measured rows below come from a session killed with `SIGKILL` after committing 937 of 938 rows, where the main file alone showed **1 of 938 rows** — silently incomplete, with no error on open.

| Form | Result |
|---|---|
| Copy `<db>.db` after a clean close | Complete (1 of 1 rows) |
| Copy `<db>.db` + `<db>.wal` after a clean close | Complete |
| Copy `<db>.db` + `<db>.checkpoint` after a clean close | Complete |
| Copy `<db>.db` alone with an uncheckpointed tail | **Incomplete: 1 of 938 rows** |
| Copy `<db>.db` + `<db>.wal` with an uncheckpointed tail | Complete (938 rows, WAL replayed on open) |
| Move the pair to another directory, names unchanged | Complete (938 rows) |
| Rename the main file only, leaving the WAL behind | **Incomplete: 1 of 938 rows**, and the orphaned `<db>.wal` is ignored |

Companion names are derived from the main file name, so any rename or move must carry `<db>.wal` and `<db>.checkpoint` along under the same base name. A file-level copy taken while a writer is active should include `<db>.wal`; otherwise close the writer first — or run `rtsql checkpoint <db>` to fold the WAL into the main file — and verify with `rtsql <db> "SELECT count(*) FROM t"` on the copy.

These pairing rules are enforced, not just documented: a `.db` and its `.wal` carry a pairing anchor (the header salt), and every open — of the source or of a backup copy — refuses and names a `.wal` from a different lineage, a checkpoint site from another or stale lineage, or a WAL with an incomplete or corrupt tail. An orphaned or mistyped companion is never silently trusted. A `rtsql backup` copy is a single `.db` with no companion dependencies: it opens as-is, as a checkpoint-clean database.

Manual recovery with a backup copy: put the copy's `.db` back under the original name and open the database read-write once — the WAL written after the backup replays on top of it exactly as it would on the original main file. The replay is coherent because the backup window forces a checkpoint before copying, so the copy is precisely the checkpoint-site state at backup time; anything the source committed later sits in its `.wal` and replays from there. The family rules still apply to the restored set: keep the copied `.db` and the surviving `.wal`/`.checkpoint` under one base name.

Databases created or written by this version carry the v2 pairing anchor in their file headers; older RTsql binaries cannot open them (the header is rejected as a newer file version). The copy of such a database is byte-identical (encrypted databases copy as the same ciphertext) and needs the same key.

Schema changes are durable at the statement boundary: a successful `CREATE TABLE`, `CREATE INDEX`, `CREATE VIEW`, `ALTER TABLE` (`ADD COLUMN` — with or without `PRIMARY KEY` / `UNIQUE` / `FOREIGN KEY` — `ADD CONSTRAINT` / `DROP CONSTRAINT ... CHECK`, `RENAME TO`), or `CREATE TABLE AS SELECT` writes its catalog changes to disk as part of the statement's commit, so a process killed at any later instant still finds the schema either before or after the statement — never torn — on reopen, and WAL replay recovers the rows. The remaining crash window is `DROP` statements (whose page release is checkpoint-based); after that, verify with `rtsql check <db>` or take a fresh `rtsql backup` / `dump` / `restore`.

`rtsql delete <db>` removes one database family; `./install.sh --uninstall --purge-data` wipes the whole data directory during uninstall. Neither is recoverable through RTsql.

### Delete a database

```bash
rtsql delete demo --dry-run
rtsql delete demo
```

`delete` removes `<db>.db` together with its `.wal` and `.checkpoint` companions, reports the freed bytes per file, and exits 0. When a derived-key cache file already exists, the same per-file report lists it on `--dry-run` or deletes it after the main file; when no cache file exists, no extra line is added. It is a file-level management operation: it does not open the database, does not validate content, and needs no `--key` even for an encrypted database. A database currently open in another session is refused with exit code 4 and nothing is deleted, including the cache file; a missing database is refused with exit code 1. Companion files that are already absent are reported as `absent` and are not an error.

### Create an encrypted database

```bash
rtsql new secure --key 'replace-with-a-password'
rtsql --key 'replace-with-a-password' secure "CREATE TABLE notes (id INTEGER PRIMARY KEY, body TEXT)"
rtsql --key 'replace-with-a-password' secure "INSERT INTO notes VALUES (1, 'private')"
rtsql --key 'replace-with-a-password' secure "SELECT id, body FROM notes"
```

`--key` takes precedence over `--password-file`, which takes precedence over `RTSQL_KEY`:

```bash
RTSQL_KEY='replace-with-a-password' rtsql secure "SELECT id, body FROM notes"
```

To migrate by export and import:

```bash
rtsql dump demo > demo.sql
rtsql new secure-copy --key 'replace-with-a-password'
rtsql --key 'replace-with-a-password' restore secure-copy demo.sql
```

Opening an encrypted database with no `--key`, `--password-file`, `RTSQL_KEY`, or valid derived-key cache returns exit code 5, as do opening a plaintext database with a password and using the wrong password. A valid cache opens the same canonical path without a password for 900 seconds, and a hit does not extend that expiry. `rtsql key set`, `key remove`, and `key status` write, delete, and show the derived key; they do not store the password. An empty password is rejected with exit code 2 before a database is opened.

### Uninstall

Run these commands from the source checkout:

```bash
./install.sh --uninstall
```

This removes the installed binary and completion files but keeps `$RTSQL_HOME` (or `$HOME/.rtsql` by default).

```bash
./install.sh --uninstall --purge-data
```

`--purge-data` additionally prints and deletes the data directory. This deletion is not recoverable through RTsql.

## CLI surface

Run `rtsql --help` for the built-in reference. The main form is:

```text
rtsql [OPTIONS] [DB] [SQL] [COMMAND]
```

| Command | Purpose |
|---|---|
| `rtsql <db> <sql>` | Execute one SQL statement or a semicolon-separated script |
| `rtsql <db>` | Enter an interactive session, reading statements from stdin |
| `rtsql new <target>` | Create an empty named database or path |
| `rtsql list` | List databases in the centralized storage directory |
| `rtsql schema <db>` | Print user-table DDL (column types render as standard names: `INTEGER`, `TEXT`, `FLOAT`, `BOOLEAN`, `DATE`, `TIMESTAMP`, `DECIMAL`, `BLOB`) |
| `rtsql dump <db>` | Export DDL and rows as SQL text (same type-name rendering; a `dump` → `restore` round-trip recreates the schema and rows) |
| `rtsql restore <db> <file>` | Restore a dump into an empty database; `-` reads stdin |
| `rtsql import <db> <table> <file\|-> --csv` | Import CSV with a matching header row, or auto-create the table from the header; `-` reads stdin; `:memory:` targets are accepted |
| `rtsql delete <db> [--dry-run]` | Delete a database and its `.wal` / `.checkpoint` companions; `--dry-run` only lists them |
| `rtsql checkpoint <db>` | Flush committed data into the main file (truncate WAL, advance the checkpoint site); the clean sync point before a file-level backup or handoff |
| `rtsql backup <db> <dest>` | Copy the database inside a write-quiesced window into a single `.db` and verify the copy by default (read-only open + integrity scan + per-table row counts); success prints one summary line. Exits `1` on an existing destination or any verification difference (the copy stays on disk; delete it before retrying), `4` on a locked source, `5` on a wrong key; `<dest>` resolves like a database name (bare name → centralized storage, `/` → direct path) and is never overwritten |
| `rtsql check <db>` | Read-only structural integrity scan (page census, catalog, data/overflow chains, index trees); damage is reported one line per finding with its page and cause, a clean database prints a single confirmation. Exits `0` clean, `1` on error-level findings (informational ones do not change the code), `4` on lock conflict, `5` on a wrong key; `:memory:` and `--readonly` combinations are usage errors (`2`). Never repairs or modifies the file; a database with pending WAL must first be opened read-write once to recover (a pure-read session suffices — replay runs at open and the read-write close truncates a WAL that held transaction records) |
| `rtsql stats <db> <table>` | Summarize count, null rate, distinct values, ranges, and numeric percentiles |
| `rtsql sample <db> <table> [n]` | reservoir-sample rows; default `n` is 10 |
| `rtsql profile <db> <table> [--top n]` | Profile columns and frequent String values; default top count is 5, maximum 20 |
| `rtsql serve <db> --listen <addr>` | Serve the database to PostgreSQL 3.0 wire clients until a shutdown signal; see [Database server](#database-server) |
| `rtsql completions <bash\|zsh\|fish>` | Generate a completion script; this command is hidden from `--help` |

### Interactive session

`rtsql <db>` without SQL enters an interactive session that reads statements from standard input. Statements end with `;` and may span multiple lines. From a pipe or a file (`rtsql <db> < script.sql`) statements execute in order and the session stops at the first failure, with the same exit codes as one-shot. In a terminal Ctrl-C interrupts the current statement or clears the current input, and EOF or `.quit` exits; an uncommitted transaction is rolled back at exit. There is no line editing or history.

Eight meta commands are available. They are not SQL, need no `;`, and one line is one command:

| Command | Purpose |
|---|---|
| `.quit` | Leave the session |
| `.help` | Show the command list |
| `.mode table\|json\|csv\|tsv` | Set the output format from here on |
| `.tables` | List user tables of the main and attached databases |
| `.schema [NAME]` | Show CREATE TABLE statements, for one table if NAME is given |
| `.databases` | List the main and attached databases |
| `.timer on\|off` | Print stage timing of each statement on stderr |
| `.detach NAME` | Detach an attached database |

### Read-only sessions

`rtsql --readonly <db> <sql>` opens the database with an advisory shared lock instead of the default exclusive lock, so many readers can observe one file at the same time while a writer still runs alone.

- **Many readers, one writer:** read-only sessions share the lock with each other; a read-write session excludes readers and other writers, and a read-only session excludes a read-write one. A conflict waits out a configurable budget — `--busy-timeout <ms>` or `RTSQL_BUSY_TIMEOUT`, default 5000 ms; `0` waits only for an internal ~8 ms visibility floor — and exit code `4` is reported only when the budget is exhausted. The budget applies to every command that opens a database, for the exclusive and the shared lock alike; `:memory:` accepts and ignores it, and the `delete` lock probe never waits.
- **No pending WAL:** a read-only session runs no recovery, so an open is refused when the `.wal` still holds unreplayed records. The message names the read-write path that performs the recovery; the exit code is `1`.
- **No writes at all:** recovery and checkpoint are skipped, and `INSERT` / `UPDATE` / `DELETE` / `UPSERT` / `REPLACE` and every DDL statement are refused at plan time with SQLSTATE `25006` (exit code `3`). `SELECT`, `ATTACH`, and transaction statements are unaffected. The CLI renders the code: text formats end the stderr error line with ` [SQLSTATE 25006]`, and `--format json` reports the error as a single-line JSON object on stderr carrying a `sqlstate` field (omitted when the error has no class).
- **Cross-database:** `ATTACH` inside a read-only session opens the attached database read-only as well.
- **Encrypted databases:** pass `--key`, `--password-file`, or `RTSQL_KEY` as usual. A valid derived-key cache for the same canonical path also opens the database, and a wrong password still fails with exit code `5`.
- **Main command only:** combining `--readonly` with a lifecycle or analysis subcommand is a usage error (exit code `2`) — those commands keep their read-write open.

### Single-writer sessions

Within one open database — including `Database` clones of the same open in library use — write statements take an in-process write gate, so concurrent writers observe a deterministic contract:

- **Explicit transactions hold the gate to termination:** the first write statement of an explicit transaction takes the exclusive write gate and holds it until the transaction commits or rolls back; later write statements of the same transaction re-enter without re-taking. `BEGIN` and read statements are not gated, and a statement that fails does not terminate the transaction.
- **Second writer queues, then times out:** another write transaction's first write statement waits at the gate inside the same busy-timeout budget — `--busy-timeout <ms>` / `RTSQL_BUSY_TIMEOUT` / `Database::open_with_lock_wait` (default 5000 ms; `0` is an immediate in-process decision). When the holder terminates within the budget, the queued writer proceeds and both transactions' effects land in order (first committer's update is never lost). When the budget is exhausted, the statement fails with the `database is locked` error as a statement-level failure (exit code `3`), leaving the transaction active so it can retry after the holder terminates.
- **Auto-commit DML and CALL writes are exclusive:** an auto-commit `INSERT`, `UPSERT`, `INSERT ... SELECT`, `UPDATE`, `DELETE` or `CALL` write statement is its own complete transaction and takes the exclusive gate at every isolation level for the statement's duration, releasing it when the statement returns; concurrent writes run serially (concurrent increments of one row match a serial order, concurrent inserts of one primary key leave one success and one `Duplicate key`).
- **Auto-commit DDL:** under the default Repeatable Read and under Read Committed, an auto-commit DDL statement (`CREATE TABLE`, `CREATE TABLE AS SELECT`, `CREATE INDEX`, `ALTER TABLE`, `DROP INDEX`, `TRUNCATE`, `CREATE VIEW`, `DROP VIEW`, `DROP TABLE`) takes the shared write gate, so it is mutually exclusive with an exclusive holder (auto-commit DML/CALL, an explicit transaction's first write, or a `backup` stop-write window) while DDL statements can run concurrently with each other under the existing per-table narrowing contract (a same-table in-flight narrowing governs concurrent same-table DDL by refusal or wait, refuses reads of that table, and leaves other tables unaffected). Under Serializable every auto-commit write statement, DDL included, takes the exclusive gate.
- **Cross-file transactions:** a routed DML write statement — one whose target table resolves to an attached database — also takes that file's exclusive gate under the participant transaction's id, and commit / rollback release the gate in every member file (primary and participants alike). Writes issued inside a registered operation handler reach attached files without taking that file's gate; they are covered only by the `CALL` statement's hold on the primary gate.
- **Cross-process contention is unchanged:** another process still meets the advisory file lock at open time — `database is locked` with exit code `4` after the busy-timeout budget. The in-process gate reuses the same budget channel and the same error family; no new exit-code category is introduced.

### In-memory databases

`rtsql :memory: <sql>` runs the whole session in memory. The full SQL surface is available, including DDL, transactions, and `ATTACH`, and no file is created: there is no `.db`, `.wal`, or `.checkpoint` companion, `close()` and `checkpoint()` do nothing, and the data is discarded when the process exits.

Lifecycle subcommands, `--key`, `--password-file`, `RTSQL_KEY`, and `--readonly` are usage errors for `:memory:` (exit code `2`) and do not create a cache directory.

### Cross-database sessions

One CLI session can register additional database files with `ATTACH '<path>' AS <alias>` and address them through qualified names (`alias.table`); bare names keep pointing at the main database. The session holds each attached file's advisory lock for its lifetime, and the `--busy-timeout` budget applies to those locks exactly as it does to the main file.

```bash
rtsql app "ATTACH 'orders' AS o; \
  INSERT INTO o.recent SELECT id, name FROM t WHERE id > 100; \
  SELECT COUNT(*) FROM o.recent"
```

- **Writes route to the attached file:** `INSERT`, `UPDATE`, `DELETE`, and the upsert forms on `alias.table` run against that file with its own transaction, WAL, and buffer pool. Outside `BEGIN` every file commits independently: when a statement fails, the statements before it stay committed — including the ones that touched other files.
- **Explicit transactions span files:** a write to an attached database inside `BEGIN` joins the explicit transaction. `COMMIT` and `ROLLBACK` cover every file the transaction wrote to, and a statement that fails rolls back the whole transaction, attached writes included.
- **DDL stays local:** attached databases take queries and DML only — `CREATE TABLE`, `DROP TABLE`, `CREATE TABLE AS SELECT`, and other DDL on an attached target are refused at plan time.
- **`INSERT ... SELECT`:** `INSERT INTO <existing table> SELECT ...` fully materializes the source rows, then writes them through the regular insert path. The source can join tables across databases, write back into its own target table (it consumes only the rows read before the statement began), and carry `ON CONFLICT DO NOTHING` / `DO UPDATE` or `REPLACE INTO`. An explicit column list maps by position, and omitted columns take their declared `DEFAULT` or `NULL`; a source that fails leaves the target untouched, and an empty source reports `affected_rows: 0`.
- **Read-only sessions** open attached databases read-only, and every write is refused with SQLSTATE `25006` as usual.
- **List and detach in a session:** `.databases` lists the main and attached databases with their paths, and `.detach <alias>` closes an attached database and releases its alias and file lock — refused while a transaction is in progress, and the alias can be reused afterwards. In a one-shot invocation attached databases stay registered until the invocation ends.

### Automatic checkpoint by WAL size

A read-write session checkpoints the WAL automatically once the bytes appended since the last checkpoint reach a threshold, so a long-running session keeps its `.wal` file bounded. The check happens at each commit boundary (after an auto-commit statement, and after an explicit `COMMIT`), and it is deferred while another transaction of the same session is still active.

- **Default:** 16 MiB. Ordinary sessions stay far below it and keep the existing behavior, where only `close()` and an explicit checkpoint truncate the WAL.
- **Explicit:** `rtsql checkpoint <db>` runs the same truncation on demand and prints one confirmation line — a clean database reports `no pending work` and still exits `0`. Use it as the sync point before an external backup or file handoff.
- **Environment variable:** `RTSQL_WAL_CHECKPOINT_BYTES=<bytes>` overrides the threshold; the same value is reachable from the library through `Database::set_checkpoint_bytes_threshold`. A value of `0` disables the automatic checkpoint — the WAL keeps growing and `close()` still performs a full checkpoint.
- **Invalid values:** a non-numeric, negative, or overflowing value is refused before the database is opened, with a message naming the variable and the rejected value (exit code `2`); no file is created.
- **Failures:** if the automatic checkpoint fails, the statement that triggered it reports the error and names the checkpoint failure (exit code `3`). The data it committed stays durable — the commit is fsynced before the checkpoint runs, and a later commit retries.
- **Read-only and in-memory sessions:** they hold no WAL, so the setting has no effect there.

### Database server

`rtsql serve <db> --listen <addr>` opens the database read-write and serves PostgreSQL 3.0 wire clients on a TCP address instead of exiting. Statements keep the full one-shot SQL surface, every connection shares the single-writer engine, and the process runs until it receives a shutdown signal.

```bash
rtsql serve app --listen 127.0.0.1:5432
rtsql serve app --listen 127.0.0.1:5432 --max-connections 32
```

- **Listen address:** `--listen` defaults to `127.0.0.1:5432`. A value that does not parse as an `ip:port` address is refused before the database opens with exit code `2` (the rejected value is echoed), and an address that cannot be bound — for example an already-used port — is refused with exit code `1`, with the message naming the address.
- **Connection limit:** `--max-connections` (default 16) caps how many connections execute concurrently. Extra connections are accepted at the TCP layer but queued: their handshake is answered only after a slot frees, and they are never refused. `0` is a usage error (exit code `2`).
- **Open options:** the database is opened read-write like the main command, so `--key` / `--password-file` / `RTSQL_KEY`, `--busy-timeout` / `RTSQL_BUSY_TIMEOUT`, and the WAL and query-memory environment variables apply unchanged. `:memory:` and `--readonly` are usage errors (exit `2`), a missing database exits `1` with the `rtsql new` hint, a wrong key exits `5`, and a file locked by another writer exits `4` after the busy-timeout budget.
- **Graceful shutdown:** `SIGINT` or `SIGTERM` stops the accept loop and closes all connections — a statement that has not committed is discarded by the engine's cancellation contract — then runs `close()` (checkpoint) and exits `0`; committed data survives a reopen. While the database is still opening, the same signals exit `130` / `143` without running `close()`, exactly like the one-shot command. `SIGKILL` has no graceful path.
- **Scope:** the listener speaks the PostgreSQL 3.0 wire protocol (simple and extended query) for RTsql's SQL surface. No client authentication is performed — any startup packet user and database name are accepted — and there is no TLS.

### Output formats

`--format` accepts `table`, `json`, `csv`, and `tsv`. RTsql uses `table` for an interactive terminal and `json` otherwise unless the option is set. The `table` format truncates any cell longer than 64 characters (headers included) to its first 61 characters followed by `...`; `json`, `csv`, and `tsv` always carry the full value.

A script may pack several statements into one invocation, separated by `;`. Each statement executes in order with its own auto-commit, and a failure stops the script with its statement number. Under `--format json`, the output is JSONL — one standalone JSON object per statement line — and a successful DDL statement reports `{"affected_rows":0}`, like any other zero-row statement.

### Exit codes

| Code | Meaning |
|---:|---|
| 0 | Success |
| 1 | General I/O, storage, or format error |
| 2 | CLI usage error |
| 3 | SQL parse or execution error |
| 4 | Database is locked by another process (after the `--busy-timeout` budget) |
| 5 | Encryption-key error |
| 130 / 143 | Terminated by SIGINT / SIGTERM |

## SQL and engine capabilities

- **DDL and DML:** `CREATE TABLE`, `ALTER TABLE` (`ADD COLUMN`, `DROP COLUMN`, `ADD CONSTRAINT` / `DROP CONSTRAINT ... CHECK`, `RENAME TO`), `DROP TABLE`, `SELECT`, `INSERT` (including `ON CONFLICT DO NOTHING` / `DO UPDATE` and `REPLACE INTO`), `UPDATE`, and `DELETE`.
- **Queries:** `WHERE`, `JOIN`, `GROUP BY`, `HAVING`, `ORDER BY`, `LIMIT`, and `OFFSET`.
- **Expressions:** `IN`, `BETWEEN`, `LIKE`, `IS NULL`, `NOT`, `CASE`, `COALESCE`, `CAST`, and arithmetic operators.
- **Scalar functions:** `upper`, `lower`, `length`, `substr`, `replace`, `trim`, `abs`, `round`, `floor`, and `ceil`.
- **Date and time:** `DATE`, `TIMESTAMP`, `now`, `date`, `year`, `month`, `day`, `hour`, `minute`, `second`, `date_trunc`, `datediff`, and `INTERVAL` arithmetic.
- **Subqueries:** scalar subqueries — in `WHERE` comparisons and the select list, correlated included, with statement-level result reuse for repeated parameters — plus `IN`, `EXISTS`, and derived tables. A scalar subquery returning more than one row is refused by name (`Subquery returns multiple rows`); an empty result compares as `NULL` under three-valued logic; scalar subqueries stay refused inside a `JOIN` base `WHERE` clause.
- **Grouping:** group by column, alias, expression text, or ordinal position.
- **Aggregate expressions:** aggregates nest inside SELECT value expressions (`SELECT MAX(id) + 1`), `HAVING` conditions (`HAVING MAX(id) + 1 > 2`), and aggregate-query `ORDER BY` keys (`ORDER BY MAX(v)`); a select list can mix aggregates with plain constants (`SELECT MAX(id), 1`); the same aggregate call appearing several times shares one output column. Aggregates inside `WHERE`/`JOIN ... ON`, aggregate nesting, and non-aggregated column references without `GROUP BY` are refused at plan time.
- **Window functions:** `ROW_NUMBER`/`RANK`/`DENSE_RANK`, `LAG`/`LEAD`, and `COUNT`/`SUM`/`AVG`/`MIN`/`MAX`/`GROUP_CONCAT` with `OVER`, with `PARTITION BY` and `ORDER BY`; the default frame is the whole partition without `ORDER BY` and a running `RANGE UNBOUNDED PRECEDING..CURRENT ROW` with it, and `ROWS BETWEEN` frames are accepted. Window operators count against the per-statement query memory limit and appear in `EXPLAIN`. `QUALIFY`, named `WINDOW` clauses, `GROUPS` frames, offset `RANGE` frames, explicit frames on ranking functions, and `NULLS FIRST`/`NULLS LAST` sort qualifiers are refused at plan time.
- **Constant queries:** expressions without `FROM`, such as `SELECT 1 + 1`.
- **Transactions:** explicit library transactions and CLI `BEGIN` / `COMMIT` / `ROLLBACK` sessions.
- **MVCC:** Repeatable Read by default; opt-in Read Committed and Serializable through `Database::open_with_isolation`. Default Repeatable Read explicit transactions read their begin snapshot (no dirty reads, read-your-own-writes, commits after begin stay invisible across statements, and an updated row yields only the transaction's own version); auto-commit queries read a statement-start view. A Repeatable Read transaction that writes a row changed by another committed transaction after its begin snapshot fails with SQLSTATE `40001` and poisons the whole transaction (later statements, cursor opens and `COMMIT` return `40001`, `COMMIT` rolls the whole transaction back, and `ROLLBACK` succeeds so the transaction can be retried as a whole); disjoint writes and write-skew shapes are not aborted by other commits (Repeatable Read does not promise write-skew prevention). Auto-commit DML and CALL write statements (`INSERT`, `UPSERT`, `INSERT ... SELECT`, `UPDATE`, `DELETE`, `CALL`) take the exclusive write gate at every isolation level (Repeatable Read, Read Committed and Serializable) and run serially (concurrent increments of one row match a serial order, concurrent inserts of one primary key leave one success and one `Duplicate key`), while under the default Repeatable Read and Read Committed auto-commit DDL takes the shared write gate — mutually exclusive with exclusive holders (DML/CALL, an explicit transaction's first write, and backup's stop-write window) and concurrent with other DDL under the existing per-table DDL narrowing contract; under Serializable all auto-commit write statements, DDL included, take the exclusive gate. Exhausting the lock wait budget is still `DatabaseLocked`. Read Committed keeps per-statement views and no `40001` path; Serializable keeps its conservative global first-write criterion, `40001` poisoning and cross-file group abort. Parallel multi-writer execution and cross-process writers are not provided, and DDL is outside the Repeatable Read/Serializable guarantees.
- **Storage:** persistent schema, B-Tree primary-key indexes, WAL with frame checksums, checkpointing, crash recovery, and page reuse. `CREATE INDEX` builds a non-unique secondary index on any keyable column type — `INTEGER`, `FLOAT`, `TEXT`, `BOOLEAN`, `DATE`, `TIMESTAMP`, `DECIMAL`, and `BLOB` — single-column or multi-column composite, and backfills existing rows. Equality predicates on the indexed columns match exactly the rows whose stored values compare equal — the engine checks candidate rows by their stored values — and the row set always matches a full table scan exactly: same rows, no duplicates, no misses, at any table size, including after restart and crash recovery. Keys are 32 bytes and there is no value-length limit: a value longer than the key is stored in the tree in full, values are never truncated, and columns have no length limit. An index whose key columns are all `INTEGER` also serves range predicates in signed numeric order, and a range result also includes rows that are not in the index and for which the predicate holds, matching a full table scan. An index with a non-`INTEGER` key column uses a derived hash key and serves equality only — a range predicate falls back to a scan with the same filter, with identical results (`EXPLAIN` shows `IndexScan`/`IndexScanAll` when the index is read and `DataScan` when the fallback runs). A single-column `INTEGER` index created before this version keeps its original key bytes: equality is unchanged, and range predicates still scan.
- **Long values:** row values larger than the single-page inline capacity (~4KB) are stored automatically through overflow page chains, with no artificial length limit. Overflow is transparent to the SQL layer: `INSERT`/`UPDATE`/`SELECT`, `dump`/`restore`/`import`, crash recovery, GC and `DROP TABLE`/`TRUNCATE` release, encrypted databases, `:memory:`, and read-only sessions all handle it the same way (rows beyond page capacity previously failed with `No enough space in page`; that failure mode is gone).
- **Runtime forms:** read-only sessions over a shared lock with many concurrent readers and zero writes, plus `:memory:` databases that keep everything in memory for the life of the process.

The engine uses explicit type checks and three-valued predicate logic. It does not implicitly convert incompatible SQL types.

### Constraints

Every constraint a `CREATE TABLE` statement accepts is either enforced or rejected by name at plan time — a declared constraint is never silently ignored.

- **NOT NULL** is enforced on `INSERT` and `UPDATE`. A violating write fails with `NOT NULL constraint violation: column '<name>'`, leaving no side effects.
- **UNIQUE** is enforced on every keyable type — `INTEGER`, `FLOAT`, `TEXT`, `BOOLEAN`, `DATE`, `TIMESTAMP`, `DECIMAL`, and `BLOB` — as a single-column or a composite (multi-column) declaration, through dedicated internal unique indexes; duplicates are rejected with `Duplicate key`, `NULL` values are exempt (a row with `NULL` in any constrained column carries no key), and enforcement survives restart and crash recovery. A `UNIQUE` declared on the primary-key column is consumed by the primary key's existing uniqueness and does not create a second index. A `UNIQUE` declared on the first column of a table without an explicit `PRIMARY KEY` is enforced for every keyable type as well: an `INTEGER` first column rides the implicit first-column key, and a non-`INTEGER` first column is enforced through its own unique index — such a column also works as an explicit `UPSERT` conflict target. A `NaN` value can never sit under any key: the library API rejects a `NaN` key value by name (`invalid key value ...: NaN is not a valid key value`) and leaves no side effects, and the CLI cannot construct a `NaN` at all (`CAST('NaN' AS FLOAT)` evaluates to `NULL`).
- **PRIMARY KEY** can be declared on any keyable type — `INTEGER`, `FLOAT`, `TEXT`, `BOOLEAN`, `DATE`, `TIMESTAMP`, `DECIMAL`, and `BLOB` — and is enforced for every one of them: duplicates are rejected with `Duplicate key`, and a primary-key equality lookup reads the primary-key index (`EXPLAIN` shows `IndexScan`; the key bytes of non-`INTEGER` types are 32-byte derived hash keys, so a range predicate on such a primary key scans with a filter instead of reading the index in order). Tables without a declared primary key keep the unchanged implicit first-column behavior: an `INTEGER` first column rejects duplicate first-column values through the primary key's uniqueness, while a `FLOAT`, `TEXT`, or `NULL` first column accepts duplicates.
- **CHECK** is declared at the column or table level (optionally named with `CONSTRAINT <name>`) and enforced on `INSERT`, `UPSERT`, `UPDATE`, `INSERT ... SELECT`, and `ALTER TABLE ADD COLUMN` (which validates existing rows). A violation fails with `CHECK constraint '<name>' violated for table '<table>': <column> = <value>`, leaving no side effects; `UNKNOWN` satisfies the check. Definitions are persisted in the catalog, survive restart and crash recovery, are rendered by `rtsql schema` and `rtsql dump`, and take effect again after `rtsql restore`. Subqueries, `NOW`, placeholders, and references to other tables' columns are refused at plan time. `ALTER TABLE ADD CONSTRAINT [<name>] CHECK ...` validates the existing rows first — a violation fails with the same message and the table is unchanged — and `ALTER TABLE DROP CONSTRAINT <name>` removes the definition; a dropped constraint can be re-added under the same name, a duplicate name is refused, and the change is durable at the statement's commit point. A `CHECK` expression nested deeper than 16 levels is refused at plan time (SQLSTATE `0A000`) with the constraint and table named — the process stays alive; long equality disjunctions should be rewritten as `IN`.
- **FOREIGN KEY** is declared at the column level (`pid INTEGER REFERENCES parent(id)`) or the table level (`FOREIGN KEY (pid) REFERENCES parent(id) ...`), named or auto-named (`<table>_<column>_fkey`), with referenced keys of any keyable type, and enforced on every write path — `INSERT`, `UPSERT` (including `REPLACE INTO` and `DO UPDATE`), `UPDATE`, `INSERT ... SELECT`, and `CALL` operations. A violation fails with `FOREIGN KEY constraint '<name>' violated for table '<table>': <column> = <value>` (exit code 3, SQLSTATE `23503`), leaving no side effects; `NULL` in the referencing column is exempt. Parent-side `ON DELETE` / `ON UPDATE` actions: `NO ACTION` (the default) and `RESTRICT` refuse the parent-row write with the same error; `CASCADE` propagates the delete or key change to referencing rows (a cascaded delete cascades further down the chain); `SET NULL` nulls the referencing column. A referenced table cannot be dropped or truncated while references exist — `DROP TABLE` / `TRUNCATE` name the referencing tables and fail with SQLSTATE `2BP01` — and dropping a foreign-key key column is refused by name. Declarations are persisted in the catalog, survive restart, are rendered by `rtsql schema` and `rtsql dump`, and take effect again after `rtsql restore`.
- **`ALTER TABLE` can evolve a table after creation.** `ALTER TABLE ... RENAME TO <new>` renames a table in one statement without moving data: the old name stops existing (`42P01`), the new name serves the same rows and indexes, an existing target name is refused with no side effects, renaming to the same name is a no-op, and references follow the rename — view definitions, `CHECK` expressions that qualify columns with the table name, and the parent-table name in child foreign keys. `ALTER TABLE ADD CONSTRAINT [<name>] CHECK ...` and `ALTER TABLE DROP CONSTRAINT <name>` add and remove `CHECK` constraints (see above). `ALTER TABLE ADD COLUMN` accepts `PRIMARY KEY`, `UNIQUE`, and `FOREIGN KEY` column constraints: existing rows are validated first (a `UNIQUE` whose backfilled default would collide is refused with the table unchanged, and a `PRIMARY KEY` without a usable value for the existing rows is refused), the unique index is backfilled, the primary-key identity migrates (duplicates rejected, equality lookups read the primary-key index), and declared foreign keys are enforced from then on. Column rename and column type change are refused by name. `ALTER TABLE` inside an explicit transaction is refused with SQLSTATE `0A000`.
- **Rejected at plan time (the table is not created):** dialect-specific column options, out-of-bounds foreign-key forms (`ON DELETE` / `ON UPDATE SET DEFAULT`, `DEFERRABLE`-family characteristics, `MATCH FULL` / `MATCH PARTIAL` / `MATCH SIMPLE` spellings), foreign keys across attached databases, and `CHECK` expressions nested deeper than 16 levels. Non-`INTEGER` primary keys, `UNIQUE` on any keyable type, composite `UNIQUE`, and single-database foreign keys are accepted and enforced as described above.
- **Legacy compatibility:** the supported range of old databases and old dumps is defined by **the catalog-row layout generation** (`G1` = oldest: `__tables` rows end at the data-chain tail pointer; `G3` = current: the rows also carry the unique-roots, secondary-index and table-kind sections), not by the file format version — the version is a single product format contract (`v1`) that only declares the layout the product writes. Inside the range a legacy database opens, queries, takes writes, passes an integrity scan, rebuilds on open and can be dumped; a legacy database with a pending write log recovers its committed rows; an old dump restores into a new database with equivalent rows, and the restored database uses the current format, keeps accepting writes and can be dumped again. A write has one visible consequence: the catalog row of the **written** table is rewritten to the current layout, while tables that were not written keep their own generation. Old dumps that declare a non-integer `PRIMARY KEY`, a `UNIQUE` on a non-`INT` column, or a composite `UNIQUE` restore as-is into the current format: the declarations land in the catalog, `dump` / `schema` render them, and they are enforced in the restored database. Outside the range the input is refused explicitly and located to the statement: a `NULL` in a `NOT NULL` column (`NOT NULL constraint violation: column '<name>'`) fails the restore with exit code 3, naming the cause and the failing statement number — rows written before `NOT NULL` enforcement that hold `NULL` in a `NOT NULL` column fail for that reason. Migration path: backfill the `NULL` and restore again, or delete that row and restore again. A file whose format version is newer than the supported one is refused (`NewerFileVersion`, exit code 1) and a file without a file header is refused (`NotADatabase`, exit code 1) — the product does not sniff old formats and does not guess a migration.

### Write surface

`INSERT` and `UPDATE` accept the SQLite-subset write surface. A rejected write leaves no side effects: `INSERT`, `UPDATE`, `DO NOTHING` and `DO UPDATE` are fully validated before any row is touched, while a `REPLACE INTO` that fails validation after deleting the conflicting rows is rolled back with the deleted row's primary-key and unique-index entries restored.

- **Column list:** `INSERT INTO t (col, ...) VALUES ...` accepts any subset of the table's columns in any order. Omitted columns take their declared `DEFAULT`, or `NULL` when no default is declared; a `NOT NULL` column filled that way is rejected by name. `DEFAULT` inside `VALUES` is equivalent to omitting that column. Declared defaults are persisted in the catalog, apply after restart, and are rendered by `rtsql dump` and `rtsql schema`.
- **Value types:** a written value must match the column's declared type. `NULL` is exempt, date columns accept their typed literals, a `FLOAT` column accepts integer values (stored as the equivalent float), and any other cross-type write is rejected with `column '<name>' expects <TYPE>, got <type>`. The `dump` / `restore` / `import` paths run through the same rule.
- **Declared defaults:** a `DEFAULT` literal in `CREATE TABLE` or `ALTER TABLE ADD COLUMN` is validated against the column type at plan time under the same rule — `NULL` is exempt, a `FLOAT` column upgrades an integer literal (persisted as the float), a `DATE`/`TIMESTAMP` column parses the string (an invalid date is refused), and other cross-type declarations are rejected with `DEFAULT type mismatch: column '<name>': expected <TYPE>, got <type>` before the table exists. Typed date literals such as `DEFAULT DATE '2026-01-02'` are accepted, so `dump` → `restore` round-trips tables with date defaults. A `DEFAULT` literal's length is additionally bounded by the catalog column row's in-page capacity (~4KB): an oversized default is rejected at plan time with `DEFAULT type mismatch: column '<name>': DEFAULT value is too large for the catalog page capacity` — before the table exists, with no side effects. Written values are not subject to this limit (oversized rows go through the overflow page chains).
- **`UPDATE ... SET` expressions:** several columns may be assigned at once, and each right-hand side accepts a full value expression — column references evaluate against the row's old values as one snapshot (`SET a = a + 1, b = a` reads the old `a`), plus arithmetic, `CAST`, `CASE`, `COALESCE`, and scalar functions. The write type gate, `NOT NULL`, key-column type checks, collision prechecks, rekey, and unique/secondary index maintenance all apply to the evaluated values; a failing assignment leaves the row untouched. Aggregate calls and subqueries on the right-hand side are refused at plan time.
- **Full-table `UPDATE`/`DELETE`:** omitting `WHERE` applies the statement to every row. The per-row semantics run row by row — write type gate, `NOT NULL`, key-column type checks, collision prechecks, rekey, and unique/secondary index maintenance — and a failure mid-statement rolls back everything the statement wrote (implicit-transaction semantics; inside `BEGIN` the statement is usable and can be rolled back with the transaction). `affected_rows` reports the actual row count. `TRUNCATE TABLE` remains the faster physical-release alternative.
- **`ON CONFLICT DO NOTHING`:** conflicting rows are skipped and are not counted in the affected-row count.
- **`ON CONFLICT (col) DO UPDATE SET ...`:** the conflicting row is updated in place. The right-hand side accepts a literal, `DEFAULT`, `excluded.<column>` (the row being inserted) or a bare column name (the conflicting row's old value), and several columns may be assigned at once. Only the assigned columns change.
- **Conflict target:** omitting the target arbitrates the primary key and every unique constraint (primary key first, then the unique constraints in declaration order — composite constraints included). An explicit target must be a single column that carries uniqueness — a primary-key column of any keyable type or a single-column `UNIQUE` column; a component column of a composite `UNIQUE` is not arbitrable by itself.
- **`REPLACE INTO`:** every conflicting row is deleted and the new row is inserted; one affected row is counted per inserted row.
- **Rejected at plan time (CLI exit code 3):** composite and non-unique conflict targets, reported as `ON CONFLICT clause does not match any PRIMARY KEY or UNIQUE constraint`; `ON CONFLICT ON CONSTRAINT`; `DO UPDATE WHERE`; MySQL's `ON DUPLICATE KEY UPDATE`; `REPLACE INTO` combined with an `ON CONFLICT` clause; assignment right-hand sides other than a literal, `DEFAULT`, `excluded.<column>` or a column reference, which includes arithmetic and function expressions. The `INSERT OR ...` upsert dialect is not reachable with this engine's SQL dialect.
- Primary-key and unique-index entries are maintained by all three actions, and the result survives restart and crash recovery.

## Encryption model

An encrypted database uses a 64-byte plaintext header followed by encrypted page records. The header contains a random 32-byte Argon2id salt and persisted KDF parameters. Each 4096-byte page is stored as a 4124-byte record containing a 12-byte nonce, ciphertext, and a 16-byte AES-GCM authentication tag. The page ID is authenticated as additional data.

Newly written WAL frames and checkpoint sites on an encrypted database are sealed. A plaintext database keeps its `.wal` and `.checkpoint` files in the existing plaintext formats. Dump output remains plaintext.

## Library API

The main entry points are:

- `Database::open(path)` — open or create with Repeatable Read.
- `Database::open_with_isolation(path, level)` — select Repeatable Read, Read Committed, or Serializable.
- `Database::open_with_key(path, isolation, key)` — open plaintext or encrypted storage.
- `Database::open_with_lock_wait(path, isolation, key, lock_wait)` — open with a configurable lock wait budget (`None` = the 5000 ms default).
- `Database::open_readonly_with_lock_wait(path, key, lock_wait)` — read-only open with the same budget.
- `Database::execute_sql(sql)` — execute SQL.
- `Database::execute_in_tx(...)` — execute inside an explicit library transaction.
- `Database::dump_sql()` — export the database as SQL text, byte-identical to `rtsql dump` output (including broken-chain warnings).
- `Database::restore_sql(sql)` — restore dump text into an empty database with the CLI `restore` semantics; the CLI `dump` / `restore` / `schema` commands reuse the same implementation.
- `Database::checkpoint()` — flush a checkpoint.
- `Database::close()` — flush the buffer pool, run a checkpoint (fails with a pending-groups error while unresolved transaction groups remain), and shut the WAL down (a failure is returned; both failing is reported together); it does **not** release the advisory file lock. The lock is held by the open storage handle, shared by every clone of the `Database`, and is released only when the last `Database` handle (clones included) is dropped or the process exits — to release the lock, drop every clone and handle or exit the process.

### Transaction and durability contracts

- **Transaction handles:** `Database::begin()` returns an owned `Transaction` handle. Handles cannot be forged — construction is crate-private, and a handle that belongs to another database/open or whose transaction has already terminated is rejected by the transaction entry points (`execute_in_tx`, `commit`, `rollback`, and their variants) with a transaction error and no side effects. The public `TransactionState` enum and `Transaction::state()` accessor are removed; a handle exposes `id()` and `snapshot()`. Dropping an active handle abandons it: the next reclaim trigger (a write statement, `begin`, `commit`, `rollback`, checkpoint, close, or the automatic checkpoint boundary) rolls back its versions; a failed cleanup keeps the registration for a later retry.
- **Commit result:** `Database::commit(tx)` returns `Result<CommitOutcome>`, and `TransactionSession::commit` returns the same outcome (mapped to `SqlError`). `CommitOutcome::Committed` is reported only after the `CommitTxn` record is confirmed durable, versions are marked committed, the active entry is removed, and version bookkeeping is cleared. `CommitOutcome::CommittedLocalPending { unresolved_tx_ids }` means the group-commit decision is already durable (the transaction is committed) while some members had not converged locally within the wait window — it is terminal and must not be retried or rolled back. SQL auto-commit/CALL and CLI transactions report it as the error `commit committed; local convergence pending: [..]` with no SQLSTATE (exit code `3`). A WAL failure during commit is reported, never turned into a silent success: a known write failure cleans up locally and returns the error; an unknown write outcome returns `commit outcome unknown: tx ...` and leaves the transaction indeterminate so recovery decides; a local finalization failure after durable persistence returns `commit persisted but local finalization failed: tx ...`, keeps the commit durable, and blocks checkpoint truncation.
- **Explicit checkpoint and close:** while unresolved cross-file transaction groups remain, `Database::checkpoint()` and `Database::close()` return `StorageError::PendingTransactionGroups { group_ids }` (`checkpoint refused: pending transaction groups remain: [...]`) and leave the WAL and checkpoint site untouched; `Database::backup_to` refuses with a pending-groups error. The automatic commit-boundary checkpoint defers instead of failing the committed transaction. `Database::close()` always runs WAL shutdown after the checkpoint attempt, returns a single failure directly, and combines both failures in `StorageError::CloseFailed`; `Database::close()` does not release the file lock (see the entry above).
- **WAL shutdown and fail-stop:** `WALBuffer::shutdown()` returns `Result<(), WalError>` — the final flush failure or an existing sticky failure; repeating it after a successful shutdown returns `Ok(())`. The first WAL flush/write failure is sticky (fail-stop): later batches are neither enqueued nor written, write statements, `Database::begin()`, and `commit` return the first WAL error (reads keep working), and `checkpoint`, `close`, and `backup` refuse to truncate the WAL.

## Architecture

SQL text is parsed with `sqlparser-rs`, planned into a physical plan, and executed by a Volcano-style executor tree. The execution pipeline reads MVCC-visible rows through a DashMap-backed buffer pool and B-Tree primary-key indexes. Fixed-size slotted pages hold serialized rows and version chains. WAL records provide redo recovery, while checkpoints persist a safe replay position and bound WAL growth. Page encryption is contained in `FileStorage`; the buffer pool and executors operate on ordinary 4096-byte page images.

## Build and test

```bash
cargo build --release
cargo test --no-fail-fast
cargo clippy --all-targets -- -D warnings
cargo fmt --check
cargo bench
```

`cargo test --test e2e_test -- --test-threads=1` runs the end-to-end journey suite: real CLI subprocesses that walk whole user journeys (lifecycle, import, crash recovery, indexes, locking, cross-database, encryption, large values, analytics, output shapes, error surfaces). It is the fastest way to verify that the database works as a whole.

The repository also contains Criterion benchmarks and SQLite comparison benchmarks under `benches/`. RISC-V 64 Linux (musl) artifacts are produced by `build-riscv64-musl.sh`; see [Cross-build for RISC-V 64 Linux (musl)](#cross-build-for-risc-v-64-linux-musl).

On 2026-10-28, Linux x86_64 `cargo build --locked --offline --release --bin rtsql` produced a release binary. That binary created a temporary database at a path containing `/`, then ran `CREATE TABLE t (id INT)`, `INSERT INTO t (id) VALUES (1)`, and `SELECT id FROM t`. The query output contained `{"columns":["id"],"rows":[[1]]}`. The same statements completed with a static `x86_64-unknown-linux-musl` binary built by `CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=/opt/musl/x86_64-linux-musl-cross/bin/x86_64-linux-musl-gcc cargo rustc --locked --offline --release --bin rtsql --target x86_64-unknown-linux-musl -- -C target-feature=+crt-static`. `ldd` reported `statically linked`. macOS was not run.

## Performance and resource comparison

Measured 2026-09-24 on an Intel i9-13900HX (32 threads) Linux machine: RTsql 0.1.0 (release build) versus SQLite 3.37.2 (system `libsqlite3` linked via `rusqlite`, plus the `sqlite3` CLI). Both engines run with default settings on the same synthetic `bench (id INTEGER PRIMARY KEY, name TEXT, value INTEGER)` table; RTsql auto-commits each statement through its WAL while SQLite uses its default rollback journal. These are single-machine observations, not benchmark guarantees.

Appending a frame, a commit wait returning, and a checkpoint are three different promises. The commit wait returns after that batch's `sync_all`. Concurrent commits can share one batch, so the per-statement INSERT row is not a count of one fsync per statement. Both engines are on their default journal and sync settings. Seeing `sync_all` run, or killing the process with `SIGKILL` and reopening, does not show that power loss has been tested.

Engine-level operations (Criterion in-process benchmarks against the engine API, mean of 20 samples; reproduce with `cargo bench --bench sqlite_compare`):

| Operation | RTsql | SQLite | Faster |
|---|---|---|---|
| INSERT 100 rows (per-statement commit) | 4.8 ms (~20,800 rows/s) | 251.3 ms (~400 rows/s) | RTsql ~52x |
| PK point lookup (1k-row table) | 1.57 µs | 6.80 µs | RTsql ~4.3x |
| Full scan of 1k rows | 297 µs | 98 µs | SQLite ~3x |

CLI-level footprint (one-shot process loading 2,000 rows plus `SELECT COUNT(*)`):

| Metric | RTsql | sqlite3 |
|---|---|---|
| Load time (2,000 inserts) | 3.2 s | 5.3 s |
| Peak RSS | ~16.4 MiB | ~4.1 MiB |
| Main database file after close | 300 KiB | 48 KiB |
| One-shot `SELECT 1` latency (mean of 50 runs) | 6.5 ms | 1.2 ms |
| Binary size | 6.7 MB | 1.6 MB |

One-shot latency and peak RSS are re-measured values from 2026-09-26, after the zero-work close skip landed (read-only sessions no longer checkpoint on close; the default multi-thread runtime was retained after a measured flavor evaluation). The load-time row keeps its 2026-09-24 value because the load path is unchanged.

Reading the numbers: RTsql's per-statement insert path and index lookups are fast, its full-scan path is currently slower than SQLite's, and one-shot invocations carry the fixed cost of an async runtime, while read-only closes no longer add a checkpoint on top (zero-work closes skip it). SQLite is three decades more mature; treat these tables as a snapshot of where RTsql stands today, and re-run the benchmarks on your own hardware before drawing conclusions.

## Known limitations

- On 2026-10-28, Linux x86_64 `cargo build --locked --offline --release --bin rtsql` produced a release binary that created a temporary database at a path containing `/` and ran `CREATE TABLE t (id INT)`, `INSERT INTO t (id) VALUES (1)`, and `SELECT id FROM t`. The query output contained `{"columns":["id"],"rows":[[1]]}`. The same statements completed with a static `x86_64-unknown-linux-musl` binary built by `CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=/opt/musl/x86_64-linux-musl-cross/bin/x86_64-linux-musl-gcc cargo rustc --locked --offline --release --bin rtsql --target x86_64-unknown-linux-musl -- -C target-feature=+crt-static`. `ldd` reported `statically linked`. macOS was not run. Windows file I/O is not implemented. RISC-V 64 Linux is delivered as a static musl cross-build artifact and has not been validated on real RISC-V hardware.
- Newly written WAL frames and checkpoint sites on an encrypted database are sealed. A plaintext database's `.wal` and `.checkpoint` stay in the existing plaintext formats, and dump output remains plaintext.
- There is no in-place plaintext/encrypted conversion; use `dump` and `restore`.
- Key rotation and an encryption performance baseline are not included. Page format and companion-file formats are unchanged.
- Argon2id runs when an encrypted database is opened. A small dev-profile sample recorded on 2026-09-24 took about 0.35–0.39 seconds, versus sub-millisecond plaintext opens; this is an observation, not a benchmark guarantee.
- Repeatable Read is the default and is a real snapshot contract: explicit transactions read their begin snapshot (no dirty reads, read-your-own-writes, commits after begin stay invisible across statements, and a row updated in the transaction yields only the transaction's own version); auto-commit queries read a statement-start view. Writing a row changed by a committed transaction after begin fails with SQLSTATE `40001` and poisons the whole transaction (subsequent statements, cursor opens and `COMMIT` return `40001`, `COMMIT` rolls the whole transaction back, while `ROLLBACK` succeeds and allows a whole-transaction retry); disjoint writes and write-skew shapes are not aborted by other commits, because Repeatable Read does not prevent write skew. Auto-commit DML and CALL writes take the exclusive write gate at every isolation level and run serially (concurrent increments of one row are serial-equivalent and concurrent inserts of the same primary key yield one success and one `Duplicate key`); under the default Repeatable Read and Read Committed, auto-commit DDL takes the shared write gate, mutually exclusive with exclusive holders (DML/CALL, an explicit transaction's first write, and backup's stop-write window) while DDL statements run concurrently under the existing per-table narrowing contract, and under Serializable all auto-commit writes including DDL take the exclusive gate. Exhausting the lock wait budget still returns `DatabaseLocked`, and reads do not take the gate. Read Committed is opt-in through the same API and keeps per-statement views and no `40001`; Serializable is opt-in through `Database::open_with_isolation` and keeps its conservative global first-write criterion (`40001`, whole-transaction poisoning and cross-file group abort). Parallel multi-writer execution and cross-process writers are not provided, and DDL is not covered by the Repeatable Read or Serializable guarantees. Page, WAL and file formats are unchanged and need no migration.
- User-defined functions, time-zone types, `TIMESTAMPTZ`, and `INTERVAL` storage columns are not included.
- There is no multi-user role model or remote access control.
- CI, packaged releases, `cargo install` publication, and generated man pages are not part of this repository's current delivery surface.

## Documentation

- [简体中文 README](README.zh-CN.md)
- [Agent operations guide](rtsql-docs/SKILL.md)
- [Project snapshot](.agents/docs/SNAPSHOT.md)
- [Project roadmap](.agents/docs/tasks.md)
- [Milestones](.agents/docs/milestones/)

Package metadata declares `MIT OR Apache-2.0`.
