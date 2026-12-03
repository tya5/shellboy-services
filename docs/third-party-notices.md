# Third-party release notices

Every Services release uses one generated `THIRD-PARTY-NOTICES.html`. The
three binary archives and the recipes archive contain those exact bytes at
the archive root. Release assembly verifies the member before writing
`SHA256SUMS` and creating the draft. `.github/services-release-targets.json`
is the target inventory for Cargo resolution, scanning, build jobs and
archive completeness. No generated report is checked in.

`sh scripts/generate-third-party-notices.sh OUTPUT.html` uses the same pinned
cargo-about 0.9.3 and Rust 1.99.1 as Core #557, with the provenance patch and
pre-grouping requirement reconciliation used by Studio #285. It checks the
locked normal and build dependency graph independently of the scanner and
refuses missing text associations. `about.toml` is the license policy; an
allowed license alone does not prove attribution. Normal Linux CI runs the
same gate, and all three CI platforms run the file-output fixtures.

Supplements in `scripts/notice-sources/sources.json` identify each approved
package and exact version. They must point to checksum-verified locked files
or a checked-in upstream copy pinned to the corresponding revision. The
standard MIT template mechanism is reserved for explicitly approved versions
that declare MIT but ship no license text; it must disclose missing copyright
without naming a holder. No Services dependency currently uses that mechanism.
A recipe that copies third-party code or assets must include their reviewed
notices; instructions to install a separate tool do not copy it into an archive.
