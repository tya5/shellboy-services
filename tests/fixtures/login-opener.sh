#!/bin/sh
python3 - "$1" "$AUTH_URL_LOG" <<'PY'
import sys, urllib.parse, urllib.request
url = sys.argv[1]
open(sys.argv[2], 'w').write(url)
params = urllib.parse.parse_qs(urllib.parse.urlparse(url).query)
redirect = params['redirect_uri'][0]
callback = redirect + '?' + urllib.parse.urlencode({'code':'fake-code','state':params['state'][0],'iss':'https://issuer.test'})
urllib.request.urlopen(callback, timeout=5).read()
PY
