#!/bin/sh
set -eu
service_dir=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cat "$service_dir/data/board.json"
