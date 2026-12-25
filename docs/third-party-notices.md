# Third-party release notices

Every Services release uses one generated `THIRD-PARTY-NOTICES.html` and one
`THIRD-PARTY-PACKAGES.csv`. The three binary archives and the recipes archive
contain those exact bytes at the archive root. Release assembly verifies both
members before writing `SHA256SUMS` and creating the draft.
`.github/services-release-targets.json` is the target inventory for Cargo
resolution, scanning, build jobs and archive completeness. No generated report is checked in.

`sh scripts/generate-third-party-notices.sh OUTPUT.html` uses the same pinned
cargo-about 0.9.3 and Rust 1.99.1 as Core #557, with the provenance patch and
pre-grouping requirement reconciliation used by Studio #285. It checks the
locked normal and build dependency graph independently of the scanner and
refuses missing text associations.

The notice opens with a table of license kind and package count, then holds one
section per license kind. Each distinct license text, copyright line included, is
printed whole under the packages that use it. `THIRD-PARTY-PACKAGES.csv` is
written beside the notice from the same sections (#109, the contract of Core #751):
`package,version,license,copyright,parts`, UTF-8, RFC 4180 with CRLF, one row per
package and version, `parts` is `Services`. A line counts as copyright when it
starts with `Copyright`, `©`, or `(c)`/`(C)` and a year; a row's lines are unique
and sorted. `scripts/notice_packages.py` holds these rules as Core's and Studio's
copies do; Studio merges the three lists into its own release. Both files name the
same packages because one set of sections feeds both; a package without a text
stops the generator, and both files are replaced only after both were built.

`about.toml` is the license policy; an allowed license alone does not prove
attribution. Normal Linux CI runs the same gate, and all three CI platforms run the file-output fixtures.

Supplements in `scripts/notice-sources/sources.json` identify each approved
package and exact version. They must point to checksum-verified locked files
or a checked-in upstream copy pinned to the corresponding revision. The
standard MIT template mechanism is reserved for explicitly approved versions
that declare MIT but ship no license text; it must disclose missing copyright
without naming a holder. No Services dependency currently uses that mechanism.
A recipe that copies third-party code or assets must include their reviewed
notices; instructions to install a separate tool do not copy it into an archive.
