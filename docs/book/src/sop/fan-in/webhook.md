# SOP Fan-In: Webhook

The gateway exposes two authenticated HTTP entry points for webhook-triggered
SOPs:

- `POST /sop/{path}` is SOP-only. It dispatches a matching SOP and returns
  `404` when no loaded SOP declares that exact path. It never falls back to an
  agent or model call.
- `POST /webhook` checks for an exact `/webhook` SOP trigger first. If none
  matches, it retains the normal webhook chat behavior.

Run these endpoints through `zeroclaw daemon` with `sop.sops_dir` configured.
They use the daemon's shared SOP engine. A standalone `zeroclaw gateway start`,
or a daemon without the SOP subsystem enabled, returns `503` from `/sop/*`.

## Trigger

{{#sop-trigger webhook}}

The path match is exact. For example:

```toml
[[triggers]]
type = "webhook"
path = "/sop/deploy"
```

fires for `POST /sop/deploy`, but not for `/sop/deploy/` or
`/sop/deploy/production`.

## Request and response

`/sop/*` accepts an empty body or any valid JSON value. The request path becomes
the event topic and the canonical JSON body becomes its payload. Invalid JSON
returns `400`.

Send every control that is configured. With `gateway.require_pairing = true`
*and* `gateway.webhook_secret` set (the configuration shown below), a complete
request carries both:

```bash
curl -X POST http://127.0.0.1:42617/sop/deploy \
  -H 'Authorization: Bearer <paired-token>' \
  -H 'X-Webhook-Secret: <gateway.webhook_secret>' \
  -H 'Content-Type: application/json' \
  -H 'X-Idempotency-Key: deploy-2026-07-20-001' \
  -d '{"revision":"abc123"}'
```

When only one control is configured, send only that one:

```bash
# gateway.webhook_secret set, pairing not required
curl -X POST http://127.0.0.1:42617/sop/deploy \
  -H 'X-Webhook-Secret: <gateway.webhook_secret>' \
  -H 'Content-Type: application/json' \
  -d '{"revision":"abc123"}'

# gateway.require_pairing = true, no webhook secret configured
curl -X POST http://127.0.0.1:42617/sop/deploy \
  -H 'Authorization: Bearer <paired-token>' \
  -H 'Content-Type: application/json' \
  -d '{"revision":"abc123"}'
```

With durable admission disabled, a successful match returns `200` with one result per matching SOP. Admission
outcomes such as `skipped`, `deferred`, and `coalesced` are reported in that
array. Input rejected by the SOP untrusted-input guard returns `422`.

## Authentication and idempotency

Both entry points use the gateway webhook security controls:

- pairing bearer authentication when gateway pairing is required;
- the optional `X-Webhook-Secret` configured by
  `gateway.webhook_secret`; and
- webhook rate limiting.

Starting a SOP run authorizes real side effects, so dispatch fails closed:
at least one control must be configured. Every configured control must pass:
when pairing is required, send a valid `Authorization: Bearer <paired-token>`;
when `gateway.webhook_secret` is set, send its exact value in
`X-Webhook-Secret`; when both are configured, send both.

The credential policy is read **once per request**. Authorization captures an
immutable snapshot of which controls are configured and which of them the
request satisfied, and the SOP dispatch gate decides from that snapshot alone.
A configuration change that lands while a request is in flight therefore cannot
mix two security states inside one request: a request that presented no
credential is never admitted because a secret was added mid-flight, and a
request bearing a retired secret is never admitted because its replacement is
present. Rotation takes effect at next-request granularity.

```toml
[gateway]
webhook_secret = "replace-with-a-random-secret"
```

`[channels.webhook.<alias>].secret` is not a gateway credential. It belongs to
the separate webhook channel listener and verifies
`X-Webhook-Signature: sha256=<HMAC>`. Multiple channel aliases, including
disabled or stale aliases, never affect gateway/SOP authorization.

With neither gateway control configured (for example
`gateway.require_pairing = false` and no `gateway.webhook_secret`), `/sop/*`
returns the same `401` before parsing JSON or consulting the SOP engine. An
anonymous caller therefore cannot distinguish malformed JSON, engine
availability, or whether a path matches. For `/webhook`, the fail-closed
credential requirement applies only when a SOP trigger matches; an unmatched
request retains the existing chat fallback policy.

For legacy admission, optional `X-Idempotency-Key` replay protection is namespaced per SOP path, not
just per endpoint family: the same key sent to two different SOP paths (e.g.
`/sop/deploy` then `/sop/rollback`) is treated as two distinct requests, and
`/sop/*` keys never collide with `/webhook` keys. The stored key is a
length-prefixed encoding of the endpoint domain, the path namespace, and the
caller key, so it is injective: no caller-controlled value can be crafted to
land on another path's or another endpoint's replay slot. HTTP delivery is
at-most-once by attempt: the key is reserved before dispatch, so a race such
as SOP unload between matching and dispatch may consume the key without
starting a run. A duplicate response therefore says that a prior request
reserved the key and that no new dispatch started; it does not claim the prior
attempt completed successfully. A `deferred` result is observable but is not
automatically retried by the gateway.

## Durable admission (opt-in)

Set `sop.max_queued_runs` to a positive bound to retain accepted SOP-only
HTTP invocations in the daemon's SQLite run store. The default is `0` (legacy
admission). Disk-backed persistence and a managed daemon with a nonzero
maintenance interval are required. A volatile fallback cannot accept durable
work.

The initial implementation supports exactly one matching SOP with the
`parallel` or `hold` admission policy, no cooldown or decision-model gate,
and the existing shared-secret-only gateway authentication mode. A headless
SOP still needs its configured owning agent. Paired-bearer admission is not
yet supported by this opt-in path. Do not disable pairing on an otherwise
protected gateway merely to enable it. Unsupported configurations or input
are refused, not silently queued. The `/webhook` chat-compatible endpoint,
AMQP and other fan-in sources retain their existing behavior.

Supply a stable `X-Idempotency-Key` on every queued request. Use a distinct
key for each distinct delivery and repeat the same key for a retry:

- `202 Accepted`: durable acceptance, with a stable run ID in the `queued`
  result. This is a receipt, not the current execution status or a promise
  the workflow will complete. A queued invocation can already have started
  by the time the receipt arrives.
- Repeating an equivalent request under the same credential and key returns
  its recorded receipt. Reusing that key with different input returns `409`.
- `503`: the queue is full or durable acceptance failed. The sender must
  retain the invocation and retry; failure before acceptance does not consume
  its key.
- `400` or `422`: invalid input, unsupported queue policy or authentication
  mode, or content rejected by the input safety screen.

A queued run holds no execution claim. The HTTP handler records custody only;
the daemon drains eligible entries on its existing maintenance interval,
through the normal driver under the existing concurrency limits. Run
inspection and cancellation use the canonical SOP run ID; waiting-for-
approval remains a separate state. This slice exposes the queue state in the
run API and CLI; localized Web/TUI queue presentation is a separate change. Changed
definitions or revoked webhook credentials are refused at dequeue. Already executing work whose outcome is
uncertain after restart is not blindly replayed; it is reported failed.

To stop admitting new queued requests, set `max_queued_runs = 0`. Keep the
same `runs.db`, SOP subsystem, and maintenance tick active while draining
or cancelling existing accepted work. If maintenance is disabled, accepted
work remains stored but does not advance until maintenance resumes. Retained
receipts remain replayable with unchanged authentication, including after new
admission is disabled. If the configured persistent store cannot be opened,
keyed SOP webhook receipt lookup fails closed instead of falling through to
legacy execution.
Receipt retention includes the retained run history and a bounded window of
4,096 pruned-run receipts. A retry after receipt eviction is a new attempt.

Durable acceptance covers daemon restart, not exactly-once execution of
arbitrary external effects or guaranteed power-loss durability. Older daemon
binaries do not understand the new `queued` state; drain or cancel accepted
queued runs and back up the store before downgrade.

## See also

- [Fan-in overview](./overview.md)
- [Syntax](../syntax.md)
