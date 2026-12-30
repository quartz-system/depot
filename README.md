# depot

depot serves a signed quartz repository. It runs as an ordinary user and needs read access only to the promoted store. Signing keys and the writable trust policy stay on the publication machine.

Build with stable Rust and no external crates.

```text
cargo build --release --offline
cargo test --offline
```

## Serve an example

From a sibling quartz checkout, use fresh paths. The example generates a disposable trust policy alongside the repository. It also builds the Linux runner when quartz-framework is present.

```text
cargo run --offline -- fs example target/demo
cargo run --offline -- fs promote target/demo target/store --trust target/demo.trust
../depot/target/release/depot target/store
```

The default address is `http://127.0.0.1:8170`. Use `--port N` to change it. Port zero asks the OS for a free port. The first output line gives the address.

In another terminal in quartz, create an empty Applications directory and run the following.

```text
target/proof/runner gem install-from Applications Book.gem http://127.0.0.1:8170 local/stable quartz/document --cache target/downloads --trust target/demo.trust
target/proof/runner gem run-verified compositions/document.plan Applications/Book.gem quartz/document target/demo.trust --asset=sample.txt
```

Look for `Welcome to release 2.` in the output. To try a source repository use `fs source-example` and a separate store and policy. The client rebuilds the executable in isolation.

## Publish updates

Use the [quartz operator guide](https://github.com/quartz-system/quartz/blob/main/docs/reference/gems.md#publish-a-local-catalog) to prepare publisher-signed releases and an ordered channels file. Run these commands on the publication machine with a new generation number for each renewal.

```text
runner gem publish staging repo local 3 /private/repository-key --trust policy
runner gem promote staging store --trust policy
```

Promotion checks the signed catalog and audits every release before switching the index. Put a single repository ID and type in each store. Use a separate consumer policy when testing a new generation so publishing to staging does not advance client history.

| Store entry | Purpose |
| --- | --- |
| `metadata/` | Signed catalog, manifests and detached signatures |
| `objects/` | Payloads named by SHA-256, shared across releases |
| `history/` | Previous generation indexes for preservation |
| `current` | The only index served, changed by atomic rename |

The running server reads the selected index on each request. A client crossing a promotion between requests can encounter a mismatched catalog and signature. Retry the operation. A failed promotion can leave unused objects. Preserve older generations and their objects together. To restore an older release for clients, publish a new signed generation subject to the client's serial checks.

## Deploy behind HTTPS

Bind the TLS reverse proxy to the public address. Forward GET and HEAD to the loopback listener and preserve percent-encoded paths. Keep the store outside the proxy's public document root. Configure request timeouts and connection limits at the proxy. The server uses four workers and an 8 KiB header limit per request. A client can explicitly request HTTP/1.1 keep-alive for up to 32 GET or HEAD requests per connection. Each request reads the current repository index. Idle reads time out after five seconds. Requests with transfer encoding or a nonzero body length are refused. Only indexed files are available. No write or administrative endpoint exists.

For a small VPS, upload the contents of `objects/` to an HTTPS host under their exact digest names. Check each copy before advertising it. Copy `metadata/` to the VPS, then replace `current` by rename on the same filesystem. The VPS needs no payloads in this arrangement.

```text
depot /srv/depot --port 8170 --artifacts https://objects.example/quartz
```

The server redirects payload requests to `https://objects.example/quartz/DIGEST`. The client follows HTTPS redirects and verifies the returned digest. Direct loopback HTTP clients do not follow redirects. Use an HTTPS proxy for this layout.

Keep the publication store protected from writes by untrusted users. Depot relies on the publisher to produce that store. Clients independently verify both signatures and enforce expiry and replay protection.
