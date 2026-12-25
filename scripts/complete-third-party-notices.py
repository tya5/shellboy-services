"""Render the notice and the package list from the same validated sections (Services #109, as Core #751)."""
from collections import Counter, defaultdict
from html import escape
import json
import os
from pathlib import Path
import sys

import notice_packages
from rust_notice import SOURCES, collect

PART = 'Services'


def packages(sections):
    """One package list row per package, from the same sections the notice prints."""
    licenses, texts = defaultdict(set), defaultdict(list)
    for _, used_by, text in sections:
        for identity, license in used_by:
            licenses[identity].add(license)
            if text not in texts[identity]:
                texts[identity].append(text)
    return [notice_packages.row(*identity.rsplit(' ', 1), licenses[identity], texts[identity], PART)
            for identity in sorted(licenses)]


def render(sections, rows):
    kinds = Counter(license for item in rows for license in item['license'].split(' AND '))
    html = ['<!doctype html>\n<html lang="en">\n<meta charset="utf-8">',
            '<title>Shellboy Services third-party notices</title>', '<h1>Shellboy Services third-party notices</h1>',
            '<table><thead><tr><th>License</th><th>Packages</th></tr></thead><tbody>',
            *(f'<tr><td>{escape(kind)}</td><td>{count}</td></tr>' for kind, count in sorted(kinds.items())),
            f'</tbody><tfoot><tr><td>All packages</td><td>{len(rows)}</td></tr></tfoot></table>',
            '<p>The SQLite engine bundled by libsqlite3-sys is in the public domain.</p>']
    by_kind = defaultdict(list)
    for kind, used_by, text in sections:
        by_kind[kind].append((tuple(sorted({identity for identity, _ in used_by})), text))
    for kind in sorted(by_kind):
        html.append(f'<section><h2>{escape(kind)}</h2>')
        for names, text in sorted(by_kind[kind]):
            html.extend(('<ul>', *(f'<li>{escape(name)}</li>' for name in names), f'</ul><pre>{escape(text)}</pre>'))
        html.append('</section>')
    return '\n'.join(html + ['</html>', ''])


def main(report_file, locked_file, output, sources_file=SOURCES / 'sources.json'):
    report = json.loads(report_file.read_text(encoding='utf-8'))
    sources = json.loads(sources_file.read_text(encoding='utf-8'))
    sections = collect(report, sources, json.loads(locked_file.read_bytes()))
    rows = packages(sections)
    html, data = render(sections, rows), notice_packages.render(rows)
    # Both files are built before either is replaced.
    listing = output.with_name(notice_packages.FILE)
    staged = [(output, html.encode('utf-8')), (listing, data)]
    temporary = [path.with_name(path.name + '.part') for path, _ in staged]
    try:
        for path, (_, content) in zip(temporary, staged):
            path.write_bytes(content)
        for path, (target, _) in zip(temporary, staged):
            os.replace(path, target)
    finally:
        for path in temporary:
            path.unlink(missing_ok=True)


if __name__ == '__main__':
    main(*(Path(arg) for arg in sys.argv[1:]))
