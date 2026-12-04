# Third-party notices

CMS Harness is licensed under the [AGPL-3.0](LICENSE). The crates it is built from are listed in `Cargo.lock`, each
with its own licence on crates.io. This file names parts compiled into the binary whose licence asks for a notice,
its text and the way to its source to go with the binary.

## unixODBC 2.3.14 (LGPL-2.1-or-later)

- **What it is:** the ODBC driver manager. On Linux and macOS it is compiled into the `cms-harness` binary, so that a
  system's own database can be reached through ODBC (an `odbc:` address) without unixODBC installed on the server.
  It loads a database vendor's ODBC driver only when an address names one. On Windows the binary uses the driver
  manager that comes with Windows instead, and nothing of unixODBC is in it.
- **Who made it:** Peter Harvey, Nick Gorham and the contributors named in its `AUTHORS` file.
- **Licence:** the GNU Lesser General Public License, version 2.1 or (at your option) any later version. The full text
  is in [licenses/LGPL-2.1.txt](licenses/LGPL-2.1.txt).
- **Its source:** the copy that is compiled is the one in the Rust crate `unix-odbc` 0.1.4
  (<https://crates.io/crates/unix-odbc>), which `odbc-api` builds with its `vendored-unix-odbc` feature (see
  `Cargo.toml`). The crate takes it from <https://www.unixodbc.org/unixODBC-2.3.14.tar.gz> (its
  `vendor-unix-odbc-source.sh`), with a `config.h` and a `build.rs` of its own to compile it. That crate goes with
  the binary as `licenses/unix-odbc-0.1.4.crate` (a gzipped tar) in each release's archive and in the Docker
  image (`/usr/share/doc/cms-harness/licenses`); an upgrade package's copy of the program has the one in the
  archive of the same release and platform.
- **Changing it:** the LGPL lets you replace unixODBC in the program with a version you changed. The complete source
  of CMS Harness is at <https://github.com/Michaelzhao9/cms-harness>, so you can: put your changed copy of the `unix-odbc` crate in a folder, add
  `[patch.crates-io] unix-odbc = { path = "<that folder>" }` to `Cargo.toml`, and build with
  `cargo build --release`. To use the unixODBC installed on your own system instead, remove the
  `vendored-unix-odbc` feature from the `odbc-api` line in `Cargo.toml`: the binary then loads `libodbc` from the
  system when it starts.
