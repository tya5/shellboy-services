"""The registration list of third-party packages (Services #109, one contract with Core #751 and Studio #622).

One row per package: `package,version,license,copyright,parts`, UTF-8, RFC 4180 with CRLF, sorted by package,
then version. `license` is the SPDX requirements the notice carries a text for, sorted and joined with ` AND `;
`copyright` is the copyright lines of those texts; `parts` is where it ships (`Services` in this repository).
The row, header, copyright rule and rendering below are the same bytes-for-bytes rules as Core's
`scripts/notice_packages.py` and Studio's `tools/notice_packages.py`; the desktop package merges the three lists
and fails when they disagree.
"""
import csv
import io
import re

FILE = 'THIRD-PARTY-PACKAGES.csv'
HEADER = ('package', 'version', 'license', 'copyright', 'parts')
# Case-sensitive, so the Unicode text's "COPYRIGHT AND PERMISSION NOTICE" heading is no holder; `(c)` counts only
# with a year, so the Apache-2.0 clause "(c) You must retain ..." is no holder; a line with a year placeholder
# (the Apache-2.0 appendix, blank templates) names nobody.
COPYRIGHT = re.compile(r'^\s*(Copyright\b|©|\([cC]\)\s*\d{4})')
PLACEHOLDER = re.compile(r'[\[<{]\s*(yyyy|year)\s*[\]>}]', re.IGNORECASE)


def copyright_lines(texts):
    """The copyright lines of the texts, each once, sorted: the order the scanner returns texts in is no part of the row."""
    return sorted({line for text in texts for line in map(str.strip, text.splitlines())
                   if COPYRIGHT.match(line) and not PLACEHOLDER.search(line)})


def row(package, version, licenses, texts, part):
    return {'package': package, 'version': version, 'license': ' AND '.join(sorted(licenses)),
            'copyright': '\n'.join(copyright_lines(texts)), 'parts': part}


def render(rows):
    out = io.StringIO(newline='')
    writer = csv.DictWriter(out, HEADER, lineterminator='\r\n')
    writer.writeheader()
    writer.writerows(sorted(rows, key=lambda item: (item['package'], item['version'])))
    return out.getvalue().encode('utf-8')

