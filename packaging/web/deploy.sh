#!/usr/bin/env bash
# Builds the page (build.sh) and puts it at https://web.nettai.n1gp.net (wrangler.toml), with signaling's wrangler, on
# the Cloudflare account it is signed in to (`npx wrangler login`), or CLOUDFLARE_ACCOUNT_ID's where that has several.
#
#   bash packaging/web/deploy.sh
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../.."

bash packaging/web/build.sh release target/web/site
# (Cloudflare compresses what it sends itself.)
rm -rf target/web/deploy
mkdir -p target/web/deploy
cp target/web/site/{index.html,_headers,sizes.json,*.js,*.wasm,*.svg} target/web/deploy/
if [ -d target/web/site/snippets ]; then cp -R target/web/site/snippets target/web/deploy/; fi
signaling/node_modules/.bin/wrangler deploy --config packaging/web/wrangler.toml
