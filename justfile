set positional-arguments

# Build Linux, macOS and Windows binaries into dist/ (run on macOS; see README).
build:
    ./build-binaries.sh

# Build and validate the Worker without contacting Cloudflare.
build-worker:
    cd server && npm ci --no-audit --no-fund && npm run build

# Deploy only the Worker to the configured Cloudflare account.
deploy-cloudflare: build-worker
    cd server && npm run deploy -- --prebuilt --no-provision --secrets-file .secrets.production
