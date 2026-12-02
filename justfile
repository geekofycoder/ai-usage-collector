set positional-arguments

# Build the native Rust executable and the Cloudflare Worker bundle.
build: build-worker
    cargo build --locked --release --bins

# Build and validate the Worker without contacting Cloudflare.
build-worker:
    cd server && npm ci --no-audit --no-fund && npm run build

# Deploy only the Worker to the configured Cloudflare account.
deploy-cloudflare: build-worker
    cd server && npm run deploy -- --prebuilt --no-provision --secrets-file .secrets.production

# Deploy the Worker and publish a GitHub release from the current commit.
deploy tag="":
    #!/usr/bin/env bash
    set -euo pipefail

    fail() { printf '%s\n' "$*" >&2; exit 1; }
    remote=$(git remote get-url --push origin)
    repo_info=$(gh repo view "$remote" --json nameWithOwner,viewerPermission --jq '[.nameWithOwner, .viewerPermission] | @tsv')
    IFS=$'\t' read -r repo permission <<< "$repo_info"
    case "$permission" in
      ADMIN|MAINTAIN|WRITE) ;;
      *) fail "GitHub grants $permission access to $repo. Point origin at your fork. For Cloudflare alone, run just deploy-cloudflare." ;;
    esac

    git diff --quiet HEAD -- && git cat-file -e HEAD:server/cloudflare.config.ts || fail "Commit the deployment changes before releasing."
    commit=$(git rev-parse HEAD)
    tag=$1
    if [[ -z "$tag" ]]; then
      package_id=$(cargo pkgid --locked)
      version=${package_id##*#}
      tag="v${version##*@}"
    fi
    [[ "$tag" =~ ^v[0-9]+\.[0-9]+\.[0-9]+([.-][a-zA-Z0-9]+)*$ ]] || fail "Use a version tag such as v0.2.1."
    tag_ref="refs/tags/$tag"
    remote_tags=$(git ls-remote "$remote" "$tag_ref" "$tag_ref^{}")
    tagged_commit=$(awk -v ref="$tag_ref" '$2 == ref { tag = $1 } $2 == ref "^{}" { commit = $1 } END { print (commit ? commit : tag) }' <<< "$remote_tags")
    [[ -z "$tagged_commit" || "$tagged_commit" == "$commit" ]] || fail "$repo already uses $tag for a different commit. Choose a new version tag."

    workflow_state=$(gh workflow list --all --repo "$repo" --json path,state --jq '.[] | select(.path == ".github/workflows/release.yml") | .state')
    [[ "$workflow_state" == active ]] || fail "Enable the release workflow in $repo before deploying."
    secrets=$(gh secret list --repo "$repo" --json name --jq '.[].name')
    for secret in AIC_SERVER_URL AIC_UPLOAD_KEY; do
      grep -Fxq "$secret" <<< "$secrets" || fail "Set the $secret Actions secret in $repo before deploying."
    done

    echo "Deploying the Cloudflare Worker."
    just deploy-cloudflare

    if [[ -z "$tagged_commit" ]]; then
      echo "Pushing $tag to $repo to start the release build."
      git push "$remote" "$commit:$tag_ref"
    fi
    echo "Waiting for the $tag release workflow in $repo."
    for attempt in {1..12}; do
      run_id=$(gh run list --repo "$repo" --workflow release.yml --event push --branch "$tag" --commit "$commit" --limit 1 --json databaseId --jq '.[0].databaseId // empty')
      [[ -z "$run_id" ]] || break
      sleep 5
    done
    [[ -n "$run_id" ]] || fail "The Worker is deployed, but no release run appeared. Check https://github.com/$repo/actions and rerun just deploy $tag."
    gh run watch "$run_id" --repo "$repo" --interval 10 --exit-status || fail "The Worker is deployed. Inspect or rerun the failed GitHub workflow, then run just deploy $tag again."
    release_url=$(gh release view "$tag" --repo "$repo" --json url,assets,isDraft --jq '
      ["SHA256SUMS", "aic-linux", "aic-macos", "aic.exe", "install.sh"] as $expected
      | select(.isDraft == false and ($expected - [.assets[].name] | length == 0))
      | .url')
    [[ -n "$release_url" ]] || fail "The GitHub release is missing one or more expected assets."
    printf 'Published %s\n' "$release_url"
