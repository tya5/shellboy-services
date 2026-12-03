from html import escape
import json
from pathlib import Path
import sys

from rust_notice import SOURCES, collect


def main(report_file, locked_file, output, sources_file=SOURCES / 'sources.json'):
    report = json.loads(report_file.read_text(encoding='utf-8'))
    sources = json.loads(sources_file.read_text(encoding='utf-8'))
    sections = collect(report, sources, json.loads(locked_file.read_bytes()))
    html = ['<!doctype html>\n<html lang="en">\n<meta charset="utf-8">',
            '<title>Shellboy Services third-party notices</title>', '<h1>Shellboy Services third-party notices</h1>',
            '<p>The SQLite engine bundled by libsqlite3-sys is in the public domain.</p>']
    for heading, crates, text in sorted(sections):
        html.extend(('<section>', f'<h2>{escape(heading)}</h2>', '<ul>'))
        html.extend(f'<li>{escape(crate)}</li>' for crate in crates)
        html.extend(('</ul>', f'<pre>{escape(text)}</pre>', '</section>'))
    output.write_bytes('\n'.join(html + ['</html>', '']).encode('utf-8'))


if __name__ == '__main__':
    main(*(Path(arg) for arg in sys.argv[1:]))
