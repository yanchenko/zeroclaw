# How SOPs run

## Runtime contract

- SOP definitions are loaded from `<shared>/sops/<sop_name>/SOP.toml` plus optional `SOP.md`.
- CLI `zeroclaw sop` manages definitions offline: `list`, `validate`, `show`, `graph`, `rename`, `delete`.
- SOP runs are started by a live event fan-in (authenticated webhook, MQTT, filesystem, or AMQP), by the daemon's periodic SOP maintenance tick for `cron` triggers, or by the in-agent tool `sop_execute`. The remaining trigger types (peripheral and calendar) are defined and matched but not yet wired to a live event source (see [SOP Fan-In](./fan-in/overview.md)).
- Run progression uses tools: `sop_status`, `sop_approve`, `sop_advance`.
- Run state is persistent by default (`sop.persist_runs = true`). Successful initialization of the default SQLite backend stores it under `<data_dir>/sop/runs.db` and restores active runs after restart. Initialization failure logs a warning and falls back to process-local memory; opt-in durable webhook admission refuses to accept work on that fallback.
- SOP audit records are persisted in the configured Memory backend under category `sop`.

Run state and audit history are separate surfaces. See [Background work lifecycle](../architecture/background-work-lifecycle.md) for lifecycle ownership, cancellation, and restart semantics.

## Event flow

```mermaid
graph LR
    MQTT[MQTT listener] -->|topic match| Dispatch
    TOOL[sop_execute tool] -->|manual| Dispatch
    WH[Webhook request] -->|authenticated HTTP fan-in| Dispatch
    CRON[Cron trigger] -->|daemon maintenance tick| Dispatch
    GPIO[Peripheral trigger] -.->|defined, unwired| Dispatch

    Dispatch --> Engine[SOP Engine]
    Engine --> Run[SOP Run]
    Run --> Action{Action}
    Action -->|ExecuteStep| Agent[Agent Loop]
    Action -->|WaitApproval| Human[Operator]
    Human -->|sop_approve| Run
```

## Getting started

1. `sops_dir` is unset by default, so runtime SOP loading is off out of the box. Opt in by setting `sops_dir` through the gateway, zerocode, or `zeroclaw config set`. A relative value resolves against the install root (the directory holding `config.toml`), so the documented `shared/sops` yields `<install>/shared/sops`, the same directory the SOP author writes to. An absolute or `~`-prefixed value is used as-is. Setting it back to `""` (or removing it) disables runtime SOP loading again; the CLI still falls back to `<install>/shared/sops` for offline inspection.

   > **Migrating from an earlier build?** Relative `sops_dir` values now resolve against the install root, matching how `skill-bundles` directories resolve. Earlier builds had **two** different roots for the same setting, so check both before upgrading:
   >
   > | Surface on earlier builds | Root it used | Where `sops_dir = "shared/sops"` landed |
   > | --- | --- | --- |
   > | Runtime loading and local `zeroclaw sop` CLI | `data_dir` | `<data_dir>/shared/sops` |
   > | Web and RPC SOP authoring | `<install>/shared` | `<install>/shared/shared/sops` (doubled segment) |
   >
   > Both now resolve to the single canonical `<install>/shared/sops`. Inspect **both** old locations and move any definitions you find there into `<install>/shared/sops`; definitions left behind in either tree become invisible after upgrade. Definitions authored through the old web or RPC surface are the easiest to miss, because they sit in the doubled writer path rather than the location the docs described.
   >
   > Any other relative value shifts the same way: `sops_dir = "my-sops"` moves from `<data_dir>/my-sops` (runtime and CLI) or `<install>/shared/my-sops` (web and RPC authoring) to `<install>/my-sops`. Absolute and `~`-prefixed values are unaffected.
   >
   > The unset case moves too: the offline CLI fallback used to scan `<data_dir>/sops` and now scans `<install>/shared/sops`.
   >
   > `zeroclaw sop list` reads the new location, so an empty listing after upgrade means definitions are still sitting in one of the old trees.

2. Create a SOP directory, for example:

   ```text
   ~/.zeroclaw/shared/sops/deploy-prod/SOP.toml
   ~/.zeroclaw/shared/sops/deploy-prod/SOP.md
   ```

3. Validate and inspect definitions:

   <div class="os-tabs-src">

   #### sh

   ```sh
   zeroclaw sop list
   zeroclaw sop validate
   zeroclaw sop show deploy-prod
   ```

   </div>

   A definition that does not load, for example because `SOP.toml` does not parse, is named together with the reason by `sop list` and `sop validate`, and both commands exit with an error.

4. Trigger runs via configured event sources, or manually from an agent turn with `sop_execute`.

## Renaming a SOP

A SOP's name is its address: the definition lives in `<sops>/<name>/`, and every
authoring surface persists a SOP under the name it was handed. Saving an edited
SOP under a different name would write a second copy and leave the original
behind, so an edit-save rejects a name change outright. Renaming is its own
operation.

<div class="os-tabs-src">

#### sh

```sh
zeroclaw sop rename deploy-prod deploy-production
```

</div>

The daemon exposes the same operation as the `sops/rename` RPC method, taking
`{"from": "...", "to": "..."}`, and as `POST /api/sops/{name}/rename` with a
`{"to": "..."}` body. A taken target name comes back as a conflict
(`409`, RPC code `-32020`); an unknown source SOP comes back as not found
(`404`, RPC code `-32021`).

A rename:

- refuses a target name that is already taken, so it can never merge two SOPs;
- refuses a target that is not a single path component, the same check every
  other name-taking SOP operation applies;
- refuses a source that is not a real directory sitting in the SOP root. A
  symlink there would pass the name check and then redirect every read and write
  at whatever it points to, so rename checks without following links and confirms
  the source resolves inside the root before reading anything;
- re-runs strict save validation, so it cannot put a definition back on disk
  that the authoring surface would have refused to write;
- changes only the `[sop] name` value in `SOP.toml`, keeping that line's own
  comment and spacing. Steps, triggers, other comments, and `SOP.md` are left
  exactly as they were; the one cosmetic change is that a single-quoted name
  comes back double-quoted.

The directory move is a single filesystem rename and it happens last, so the SOP
exists in exactly one place at every instant: an interrupted rename can leave
neither two copies nor none. If a rename is interrupted between the manifest
rewrite and the move, the SOP keeps its old directory while the manifest already
carries the new name, so `zeroclaw sop list` reports the new name. Re-running the
same rename finishes the job.

Renaming rewrites the definition on disk, exactly like saving or deleting one. A
daemon that already loaded the old definition keeps running it until it reloads
its SOPs, and run history, audit records, and anything else that captured the old
name keeps the old name.

Applying a proposal takes the same advisory lock as creating, saving, deleting,
or renaming an SOP. The lock file, `.sop-authoring.lock` in the SOP root,
coordinates writers across processes. After acquiring the lock,
`sop_workshop apply` checks whether the target has changed since capture. If
another writer updated it while the proposal was waiting, the proposal becomes
stale and the edit is preserved.
An authoring call that cannot acquire the lock within ten seconds fails.

Reads are not serialized. Each file is replaced through an atomic rename, so a reader never
sees a truncated or half-written file. A save writes two files, `SOP.toml` and
`SOP.md`, one after the other, so a reader that runs during a save can briefly
see the manifest from one revision and the steps from the other, and a reader
racing the first save of a new SOP can see its manifest before its steps exist.
The next read after the save returns sees both files at the new revision.

Each step commits through a rename, so neither an ordinary reader nor a killed
process ever sees a step half-done. The directory holding each renamed entry is
flushed afterwards, so on Unix the ordering also survives a machine crash. If
that flush fails after the rename has already happened, the operation still
finishes and the failure is logged: the change is complete and visible, and
only the crash guarantee for that one entry is lost. macOS
honors the flush for ordering without forcing the device cache to drain, and
Windows has no directory-sync primitive, so on those platforms the last step of
the guarantee is the filesystem's to keep rather than something ZeroClaw can
force.

For trigger routing and auth details, see [SOP Fan-In](./fan-in/overview.md).


## Retained headless audit (local JSONL export)

For a procedure whose visible agent-step inputs and final outputs may be
retained locally, opt in by exact name:

```toml
[sop]
headless_audit_sops = ["my-procedure"]
```

This default-empty setting records only the task text handed to a headless
agent turn and its observed final reply or failure status. It requires the
existing persistent SQLite SOP store. It does not capture provider-private
reasoning, system prompts, injected context, raw tool payloads, or a full
provider transcript. Text is scrubbed by the existing credential redactor;
large source strings are omitted, remaining text is bounded to 2 KiB, and
truncation is explicit. Treat exported data as private. A run retains at most
32 audited attempts; after that a limit marker records that ordinary execution
continues without further text capture. The run store's normal terminal
retention applies, not a separate retention or storage system.

The local daemon socket exposes bounded pages of the existing SOP ledger.
Save a private JSONL snapshot only if the export succeeds:

```sh
umask 077
zeroclaw sop audit RUN_ID > run.jsonl.tmp && mv run.jsonl.tmp run.jsonl
```

The first row is a run-state snapshot and records the committed upper event
cursor. Later rows have the existing store's event sequence, timestamp and
kind, plus bounded audit data for audited attempts. An observed outcome
correlates to the sequence of its start. A started attempt without an observed
outcome is not proof of completion; a failed audit export exits nonzero, and a
partial temporary file is not a complete export. Earlier rows or unselected
steps may not contain audit text. An explicitly selected step whose required
start record cannot be committed is stopped before its agent turn. Failure to
append an observed result never causes the external effect to be replayed.

This is limited SOP audit evidence, not canonical conversation history or
arbitrary mid-agent resumption. The accepted session-event/runtime architecture
(#10526, #9487) owns those future capabilities. The existing SOP queue and gate
store still own admission, claims and execution transitions; export cannot
resume or repeat any tool or provider call.
