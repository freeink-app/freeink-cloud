#!/bin/sh
# The web version at /app/ through Caddy as in compose.yaml, with made-up files. For a server at https://localhost
# whose folder `web` is empty. Signing in and writing is tested in freeink-web.
set -eu
cd "$(dirname "$0")/.."

# Folders of real releases have such names.
hash=$(printf '%064d' 1)

# ask <path> <status> [<text in the headers or the body>]
ask() {
	answer=$(curl --insecure --silent --include --path-as-is "https://localhost$1" | tr -d '\r')
	case $answer in "HTTP/2 $2"*) ;; *) echo "$1 is not $2: $answer"; exit 1 ;; esac
	case $answer in *"${3-}"*) ;; *) echo "$1 without $3: $answer"; exit 1 ;; esac
}
# The same for a path below /app/, which always has the four headers. Files of a release may be kept.
page() {
	ask "$@"
	case "$1 $2" in "/app/$hash/"*" 200") keep="public, max-age=31536000, immutable" ;; *) keep=no-store ;; esac
	for header in \
		"content-security-policy: default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; worker-src 'self'; connect-src 'self'; style-src 'self'; img-src 'self'; font-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'; object-src 'none'" \
		"x-content-type-options: nosniff" "referrer-policy: no-referrer" "cache-control: $keep"; do
		ask "$1" "$2" "$header"
	done
}
put() { docker run --rm -i -v "$PWD/web:/web" --entrypoint sh "$(docker compose --profile tls config --images caddy | grep caddy:)" -c "$1"; }

# Without the web version.
page /app/ 404
page /app/index.html 404
ask /s 200 "s/page.js"

put 'cd /web && mkdir one two '$hash' && for id in one two '$hash'; do
	for file in app.js style.css cloud_bg.wasm; do echo "$id" > $id/$file; done
	echo "page $id" > $id.new
done && mv one.new index.html && mv two.new .next && rm '$hash.new' && echo secret > .hidden'
ask /app 302 "location: /app/"
page /app/ 200 "page one"
page /app/ 200 "content-type: text/html"
page /app/one/app.js 200 "content-type: text/javascript"
page /app/one/style.css 200 "content-type: text/css"
page /app/one/cloud_bg.wasm 200 "content-type: application/wasm"
# No lists, no start page for unknown paths, and nothing from elsewhere.
for path in /app/one /app/one/ /app/none /app/one/none.js /app/.hidden /app/.next /app/.gitignore \
	/app/%2e%2e/%2e%2e/etc/caddy/Caddyfile /app/..%2f..%2fetc/caddy/Caddyfile; do
	case $(curl --insecure --silent --path-as-is --output /dev/null --write-out '%{http_code}' "https://localhost$path") in
	404 | 400) ;;
	*) echo "$path is there"; exit 1 ;;
	esac
done
page /app/one/none.js 404
page "/app/$hash/app.js" 200 "content-type: text/javascript"
page "/app/$hash/cloud_bg.wasm" 200 "content-type: application/wasm"
page "/app/$hash/none.js" 404
page "/app/$hash/" 404
page "/app/$hash" 404

# A new release is there at once, and an old tab still finds its files.
put 'mv /web/.next /web/index.html'
page /app/ 200 "page two"
page /app/one/app.js 200 one

# The rest is still that of the server.
ask /v1/server 200 '"protocol"'
ask /v1/server 200 "cache-control: no-store"
ask /s 302 "location: /app/"
ask /s 302 "cache-control: no-store"
ask /s/page.js 200 "content-type: text/javascript"
ask /admin 404
ask /application 404
ask /health/live 200
put 'cd /web && rm -r one two '$hash' index.html .hidden'
echo "The web version is served as it should be"
