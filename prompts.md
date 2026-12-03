# Prompts

## Distribute with safe keys, 02 Dec 2026

<!--
cd ~/code/ai-usage-collector
codex --model gpt-6-luna --config model_reasoning_effort=high
-->

I would like to distribute the aic binary with a key baked in so that my colleagues can read and update their own directories, not others'.
How do we enable that?

---

So, today, anyone with this binary can upload, but not see their own or anyone else's data?

---

Then there's no point adding a GitHub release. I'll distribute the binaries directly. Remove that - and any related features.
Make sure `just build` builds binaries for Linux, macOS, and Windows and places them all in the same directory.
Clean up obviously redundant code, features, files, dependencies.
Test and make sure nothing is broken.
Commit (including prompts.md) and push to update the PR.

<!-- codex resume 01a235a6-2206-7792-a672-ab0f3b83f1ff -->

## Push and PR, 02 Dec 2026

<!--
cd ~/code/ai-usage-collector
codex --model gpt-6-luna --config model_reasoning_effort=high
-->

Fork this repo into my account (sanand0), commit all changes (including prompts.md) with a clear commit message, push to my fork, and create a PR to the original repo.

The PR should have a clear title and description of what it does. See `prompts.md` to understand the intent.

<!-- codex resume 01a23597-8880-7a60-a7d0-e297752d642e -->

## Set up easy running 02 Dec 2026

<!--
cd ~/code/ai-usage-collector
codex --model gpt-6-luna --config model_reasoning_effort=high
-->

How do I run target/release/aic? What are my keys? Can you store them in .env?

---

How do I give access to the bucket to another Cloudflare user? Enumerate the ways. Document it.

<!-- codex resume 01a23575-94b3-7ab1-98a0-f138644f65aa # @sanand0 -->

## Migrate to Anand's Wrangler, 01 Dec 2026

<!--
cd ~/code/ai-usage-collector
codex --model gpt-6.2-sol --config model_reasoning_effort=high
-->

Modify this application to store data on my Cloudflare instance and deploy and test. `cf` is authenticated and logged in.

---

Add a `just build` that builds the Rust binaries (and Cloudflare worker server - if any build is required) and a `just deploy` that will deploy to Cloudflare as well as to GitHub releases. Since this is not on my GitHub, the deployment to GitHub releases won't work I guess but set it up so that when I fork it, it'll work.

<!-- codex resume 01a2304f-b521-7592-ab76-cb6400bb9235 -->
