# Getting Started

This guide installs or builds Forge, starts it locally, registers a harness
Agent, and starts one explicitly scoped WorkUnit. It uses REST so each ID and
version comes from the server response. Values such as `<PROJECT_ID>` in other
examples are placeholders; the commands below extract their own IDs.

## 1. Install or build, then start Forge

The walkthrough needs Bash, curl, and jq. Choose one way to obtain Forge.

### From a release

Release archives on [GitHub Releases](https://github.com/AlRos14/forge/releases)
are named `forge-<arch>-<os>[-musl].tar.gz` (for example
`forge-x86_64-linux.tar.gz`, `forge-aarch64-macos.tar.gz`) and contain `forge`,
`forge-ctl`, and `web/dist`. The installer selects the archive for the current
platform and installs the binaries to `$PREFIX/bin` and the web UI to
`$PREFIX/share/forge/web/dist`. `PREFIX` defaults to `/usr/local` and the
installer uses `sudo` only when that location is not writable.

```bash
curl -fsSL https://raw.githubusercontent.com/AlRos14/forge/main/install.sh | bash
mkdir -p forge-walkthrough && cd forge-walkthrough
forge --data-dir ./test
```

To install manually, download the archive and `SHA256SUMS` from the same
release, then verify and extract:

```bash
sha256sum -c --ignore-missing SHA256SUMS
mkdir -p ~/forge && tar -xzf forge-x86_64-linux.tar.gz -C ~/forge
```

`forge` looks for the web UI in `FORGE_WEB_DIST_DIR`, then `./web/dist` in the
current directory, then `<prefix>/share/forge/web/dist` next to `<prefix>/bin/forge`.
Running an extracted archive from another directory therefore needs
`FORGE_WEB_DIST_DIR=~/forge/web/dist ~/forge/forge`; without web assets the API
still runs and Forge logs a warning.

### From source

Install Rust stable, Git, Node.js 24, and pnpm 10. The `forge-cli` build script
runs `pnpm install --frozen-lockfile` and builds `web/` unless
`FORGE_SKIP_WEB_BUILD=1` is set.

```bash
git clone https://github.com/AlRos14/forge.git
cd forge
corepack enable
corepack prepare pnpm@10 --activate
cargo run --locked -p forge-cli -- --data-dir ./test
```

This example uses the ignored `./test` directory. To use the normal local
installation directory instead, omit `--data-dir ./test`; Forge then uses
`~/.forge`. Do not point a real installation at a directory that you intend to
wipe. The server binds to loopback on an OS-selected port and records the
address in `<data-dir>/server.json`. Open the `management_url` printed in the
server log. Leave this terminal running.

### Discover the server URL

The embedded daemon starts by default. In another terminal, from the directory
where you started Forge, discover the saved server URL:

```bash
export FORGE_DATA_DIR="$PWD/test"
export FORGE_URL="$(jq -r '.server_url' "$FORGE_DATA_DIR/server.json")"
```

Use `~/.forge` for `FORGE_DATA_DIR` if you started Forge without the test
directory. The configuration file is `<data-dir>/forge.yaml`. Defaults are
overridden in this order: config file, environment, then supported CLI
overrides. Common settings are `FORGE_SERVER_BIND`, `FORGE_PUBLIC_BASE_URL`,
`FORGE_DATA_DIR`, `FORGE_WORKSPACE_ROOT`, `FORGE_WORKSPACE_CLEANUP_DELAY_SECONDS`,
`FORGE_JWT_SECRET`, `FORGE_WEB_DIST_DIR`, and `RUST_LOG`. The full list and
defaults are in [Configuration](architecture.md#configuration-defaults).

## 2. Register and sign in

On a new data directory, register the first local account. The first account is
the administrator used to inspect daemons and pin an Agent to a daemon. If an
account already exists, sign in as a server administrator; daemon discovery
and Agent-to-daemon pinning are admin-only. Use `/auth/login` with the same
request fields instead of `/auth/register`.

```bash
read -r -p 'Email: ' FORGE_EMAIL
read -r -s -p 'Password (at least 8 characters): ' FORGE_PASSWORD
printf '\n'

AUTH_RESPONSE="$(curl -fsS -X POST "$FORGE_URL/api/v1/auth/register" \
  -H 'Content-Type: application/json' \
  --data "$(jq -cn --arg email "$FORGE_EMAIL" --arg password "$FORGE_PASSWORD" \
    '{email:$email,password:$password}')")"
export FORGE_TOKEN="$(jq -er '.access_token' <<<"$AUTH_RESPONSE")"
unset FORGE_PASSWORD AUTH_RESPONSE

request() {
  local method="$1" path="$2"
  if [ "$#" -ge 3 ]; then
    curl -fsS -X "$method" "$FORGE_URL/api/v1$path" \
      -H "Authorization: Bearer $FORGE_TOKEN" \
      -H 'Content-Type: application/json' --data "$3"
  else
    curl -fsS -X "$method" "$FORGE_URL/api/v1$path" \
      -H "Authorization: Bearer $FORGE_TOKEN"
  fi
}
```

The examples below use `jq` to build JSON safely. REST calls require the
Bearer token. Project and Task reads follow the caller's membership; visibility
does not grant write authority.

## 3. Discover the daemon and register an Agent profile

Daemon discovery is administrator-only. Select an online host that reports an
authenticated `shell` adapter. The embedded daemon includes the shell adapter;
other harnesses appear only when installed and discovered on that host.

```bash
DAEMONS="$(request GET '/daemons')"
jq -r '.items[] | [.id, .hostname, .status,
  ([.detected_clis[] | select(.kind == "shell") | .availability] | join(","))] | @tsv' \
  <<<"$DAEMONS"
DAEMON_ID="$(jq -er '[.items[] | select(.status == "online") |
  select(any(.detected_clis[]; .kind == "shell" and .availability == "authenticated"))][0].id' \
  <<<"$DAEMONS")"

AGENT="$(request POST '/agents' "$(jq -cn --arg daemon_id "$DAEMON_ID" \
  '{name:"Local shell worker",executor_type:"shell",daemon_id:$daemon_id}')")"
AGENT_ID="$(jq -er '.id' <<<"$AGENT")"
AGENT_VERSION="$(jq -er '.version' <<<"$AGENT")"
PROFILES="$(request GET "/agents/$AGENT_ID/profiles")"
jq -r '.[] | [.id, .executor_type, (.model // "no model"), .version] | @tsv' \
  <<<"$PROFILES"
PROFILE_ID="$(jq -er '[.[] | select(.executor_type == "shell")][0].id' <<<"$PROFILES")"
request POST "/agents/$AGENT_ID/profiles/$PROFILE_ID/select" \
  "$(jq -cn --argjson version "$AGENT_VERSION" '{version:$version}')" >/dev/null
```

Agent creation supplies and selects an initial profile. The final call makes
the profile choice explicit against the Agent's returned version. For another
harness, select one actually reported in the daemon inventory and one of that
Agent's returned profiles. A remote provider or host is usable only when the
adapter supports that exact combination; unsupported combinations fail before
an Execution is admitted. Only an administrator can pin an Agent to a daemon.

The `shell` adapter runs the Execution prompt as a shell command. It is useful
for this literal smoke example and does not provide model reasoning. For
cognitive coding work, register an installed native harness such as Codex or
Claude Code and use its own selected profile and authentication. Forge does not
read the harness's private credential files.

## 4. Create a Project and register a repository

Use a local Git checkout that exists on the host where the selected daemon
runs. This example registers the Forge checkout itself; replace `REPO_PATH`
with the absolute path of the repository you intend the Agent to edit.

```bash
PROJECT="$(request POST '/projects' '{"name":"Forge getting-started example"}')"
PROJECT_ID="$(jq -er '.id' <<<"$PROJECT")"
REPO_PATH="$(git rev-parse --show-toplevel)"

REPO="$(request POST "/projects/$PROJECT_ID/repos" "$(jq -cn \
  --arg path "$REPO_PATH" \
  '{name:"main",remote_url:"",local_path:$path,default_branch:"main"}')")"
REPO_ID="$(jq -er '.id' <<<"$REPO")"
```

The path must be an existing Git repository and must be accessible at the same
absolute path from the execution host. Forge prepares the exact WorkUnit
Workspace and lease for a repository WorkUnit that requires integration. Do
not copy a Workspace path from another Task or daemon.

### Optional: connect a GitHub SCM credential and PR feedback policy

For a repository with a GitHub pull request workflow, connect the SCM credential and configure the repository policy before admitting a remote PR.

1. Connect a GitHub credential with `POST /api/v1/providers`. The request body contains `provider: "github"`, `label`, and `credential`; the secret is accepted only for connection and is never returned. Authenticate this and other REST requests with `Authorization: Bearer <access-token>`. Never put the GitHub credential in a URL or saved example.
2. Read `GET /api/v1/providers?purpose=scm` and select the owned credential handle. The Repositories settings form can connect and select this handle.
3. Set the Repo PR provider to GitHub and reference the handle with `pr_provider_config.credential_id` when creating the Repo or through `PATCH /api/v1/repos/{id}`. Forge checks Project owner/admin authority and credential ownership.
4. Read `GET /api/v1/repos/{id}/pr-feedback-policy` for `policy` and `updated_at`. Update with `PUT /api/v1/repos/{id}/pr-feedback-policy`, sending the current `expected_updated_at` and the replacement policy.
5. Ingestion defaults off. The default trusted associations are `OWNER`, `MEMBER`, and `COLLABORATOR`; `max_items_per_poll` defaults to 50. Push corrections default to `human_approval` and summary comments default to `off`. An owner/admin can explicitly choose automatic push or summary actions. Each setting is frozen into a new PR admission, so changing policy does not widen an existing admission.

Task readers can inspect feedback, same-PR rework, and external action records. Authorized Project owners/admins can approve or reject proposed actions using the exact action version. Forge does not expose a merge action; merge remains a Human operation. See the [PR feedback loop](concepts/pr-feedback-loop.md) for policy and lifecycle details.

## 5. Guided Task flow in the web UI

For ordinary work, start with the Project team and the outcome instead of
creating WorkUnits by hand:

1. Open **Team & workflow** in the Project. Add the roles the work needs, choose
   a team template, and select the Actors who are allowed to serve each role.
   Role capabilities and coordination settings stay under advanced settings.
2. Create a Task with its objective and useful context. Forge copies the saved
   Project team into the new Task; later Project default changes do not rewrite
   an active Task.
3. In the Task overview, check the copied team and the server's coordination
   state. When Forge reports that authorization is available, select an active
   supported harness-bound Agent in a role with orchestration capability, then choose
   **Prepare a proposal** or **Prepare and execute**. Forge revalidates the
   exact Actor and host before admitting a coordination turn.
4. A proposal shows its exact work plan, roles, assignments, dependencies, and
   acceptance criteria. Approve or reject that plan from the Task screen. An
   approved proposal still requires explicit materialization before it creates
   WorkUnits. **Prepare and execute** can materialize an in-limit plan and
   record the Task dispatch intent; a plan outside the saved limits returns for
   approval. Dispatch intent does not by itself prove a provider start.
5. Follow TaskLifecycle, WorkUnit readiness, review, results, and the next
   action as separate server facts. Quality requests show their destination and
   whether a Handoff or WorkUnit link exists. Pause, resume, cancellation,
   plan decisions, and authorization revocation are recorded in the Task
   intervention inbox. Project Copilot instructions appear there too; Copilot
   cannot authorize or decide for a Human.

If the Task has no eligible coordinator, the overview names the missing team requirement and links to Advanced work. The UI offers only coordinator candidates whose current harness adapter and host satisfy the capability checks; unsupported combinations fail before the turn is admitted.

### Following the team

Start in **Plan** for a project-wide view. Select a task and expand the work
groups in **Overview** to inspect what is complete and what is waiting.
**Open findings** takes you to the review evidence. The decision to create
corrections or keep a finding open only governs follow-up work. Neither
option grants external access. An open P0 or P1 continues to block acceptance
even when the team can work on independent items.

### Recovering interrupted work

When multiple attempts stop and Forge needs an explicit choice, open the
Task and find **Interrupted work** at the top. Check the names and assignments.
Use **Recover** for one item or **Recover these … items** for the listed group.
Each recovery starts a new session with the same assigned Agent and existing
work scope. The first accepted attempt clears the ambiguous block. The browser
refreshes the Task between attempts and stops on an error. Previously admitted
attempts are preserved. Check Activity for actual execution progress.
Resuming dispatch alone does not select an interrupted attempt.

### Coordinator verification and Human decisions

A coordinator can request deterministic validation only for a check key and definition digest already pinned in the Task authorization envelope. Forge runs the immutable catalog command against the exact accepted result or integration subject; the coordinator cannot supply a command or report a passing result. A schema-version-2 Gate can require a passing run for exact pinned checks. When a check or comparison needs review, Forge creates a source-bound coordinator request. A Human decision is answered through the Task interface or the versioned Human decision REST route.

## 6. REST fallback: create a TaskRole and RoleMembership

The shell walkthrough below creates a Task team directly. In the web UI, prefer
the saved Project team and the guided flow above.

```bash
TASK="$(request POST "/projects/$PROJECT_ID/tasks" \
  '{"title":"Create greeting.txt"}')"
TASK_ID="$(jq -er '.id' <<<"$TASK")"

request POST "/tasks/$TASK_ID/task-roles" \
  '{"role":"implementer","coordination_mode":"independent","policy":{}}' >/dev/null
request POST "/tasks/$TASK_ID/task-roles/implementer/members" \
  "$(jq -cn --arg agent_id "$AGENT_ID" \
    '{actor_ref:{kind:"agent",id:$agent_id}}')" >/dev/null
```

TaskRole defines the responsibility. RoleMembership admits the Agent to that
role. Neither record by itself assigns executable scope.

## 7. REST alternative: prepare from the objective

A Task with an eligible team does not require manual WorkUnits before it can
start coordination. This example assumes the Task already has an active Agent
member in a TaskRole with orchestration capability and that the Agent uses the
supported Codex CLI read-only path. The shell Agent registered above is a
literal command runner and is not a coordinator. Authorize the exact coordinator
and use the returned authorization version for the request:

```bash
TASK_VERSION="$(request GET "/tasks/$TASK_ID" | jq -er '.version')"
COORDINATION_VERSION="$(request GET "/tasks/$TASK_ID/coordination" | jq -er '.authorization_version')"
COORDINATOR_ROLE_ID="$(request GET "/tasks/$TASK_ID/task-roles" \
  | jq -er '.[] | select(.role == "orchestrator") | .id')"
COORDINATOR_AGENT_ID="<CODEX_AGENT_ID_WITH_READ_ONLY_ORCHESTRATION_PATH>"

AUTHORIZED="$(request POST "/tasks/$TASK_ID/coordination/authorize" "$(jq -cn \
  --argjson task_version "$TASK_VERSION" \
  --argjson coordination_version "$COORDINATION_VERSION" \
  --arg role_id "$COORDINATOR_ROLE_ID" \
  --arg agent_id "$COORDINATOR_AGENT_ID" \
  '{expected_task_version:$task_version,
    expected_coordination_version:$coordination_version,
    mode:"proposal",
    coordinator_task_role_id:$role_id,
    coordinator_actor:{kind:"agent",id:$agent_id},
    idempotency_key:"guided-authorize-1"}')")
COORDINATION_VERSION="$(jq -er '.authorization_version' <<<"$AUTHORIZED")"

request POST "/tasks/$TASK_ID/coordination/requests" "$(jq -cn \
  --argjson task_version "$TASK_VERSION" \
  --argjson coordination_version "$COORDINATION_VERSION" \
  '{expected_task_version:$task_version,
    expected_coordination_version:$coordination_version,
    objective:"Deliver the requested outcome",
    constraints:"Read-only repository access",
    acceptance_criteria:["The contract and tests are present"],
    idempotency_key:"guided-turn-1"}')"
```

Poll the returned request, then inspect
`GET /tasks/$TASK_ID/coordination/plans/<artifact_id>`. `proposal` creates no
WorkUnit until a Human approves the exact digest. `prepare_and_execute` can
materialize only a plan inside the authorization envelope. Materialization is
atomic and idempotent; the dispatcher still revalidates every WorkUnit, Actor,
capability, and lease. Use the manual WorkUnit path below when explicit scope
editing is intended.

## 8. Create the WorkUnit explicitly

The CLI currently has no WorkUnit creation command, so create it through the
implemented REST route. This repository WorkUnit names its Agent and requires
integration:

```bash
WORK_UNIT="$(request POST "/tasks/$TASK_ID/work-units" "$(jq -cn \
  --arg agent_id "$AGENT_ID" \
  '{title:"Write greeting",scope:"Create greeting.txt in the assigned repository",
    role:"implementer",parent_work_unit_id:null,
    assigned_actor:{kind:"agent",id:$agent_id},
    requires_integration:true,provenance:null}')")"
WORK_UNIT_ID="$(jq -er '.id' <<<"$WORK_UNIT")"
WORK_UNIT_VERSION="$(jq -er '.version' <<<"$WORK_UNIT")"
```

WorkUnit creation has no idempotency key. During validation of the original
PR14 head, this request returned `500 internal_error` with SQLite
`database is locked` after the WorkUnit had committed. A focused repair makes
the durable operation finish transaction acquire its SQLite write reservation
before reading. If any create response is still ambiguous, do not repeat the
`POST` blindly: inspect `GET "/tasks/$TASK_ID/work-units"`, match the intended
title, role, and Actor, and continue with the exact returned `id` and `version`
if that WorkUnit exists.

For a Task without a Repo, create a WorkUnit with
`"requires_integration":false`. It uses the stable per-Task/per-WorkUnit
context directory and has no Workspace or WorkspaceLease. These non-repository
Agent executions require the online embedded host and a supported local CLI
adapter. An unsupported remote daemon/provider combination is rejected before
the Execution enters `running`.

## 9. Launch the Task with prepared WorkUnits

The Human prepares the WorkUnit and then launches the Task. There is no manual
Execution form and no Execution purpose. Optional `execution_instructions` are
passed to the assigned harness instead of the generic Task/WorkUnit prompt. A
shell example uses that field as the exact command.

```bash
PROMPT="printf 'hello from Forge\\n' > greeting.txt"
WORK_UNIT="$(request PATCH "/work-units/$WORK_UNIT_ID" "$(jq -cn \
  --arg prompt "$PROMPT" \
  --argjson expected_version "$WORK_UNIT_VERSION" \
  '{expected_version:$expected_version,title:null,scope:null,
    execution_instructions:$prompt,requires_integration:null}')")"
WORK_UNIT_VERSION="$(jq -er '.version' <<<"$WORK_UNIT")"
if [[ "$(jq -r '.requires_integration' <<<"$WORK_UNIT")" == "true" ]]; then
  request POST "/work-units/$WORK_UNIT_ID/workspace" '{}' >/dev/null
fi
TASK="$(request GET "/tasks/$TASK_ID")"
LAUNCH="$(request POST "/tasks/$TASK_ID/dispatch/launch" "$(jq -cn \
  --arg key "$(uuidgen)" \
  --argjson task_version "$(jq -r '.version' <<<"$TASK")" \
  --argjson lifecycle_version "$(jq -r '.lifecycle.version' <<<"$TASK")" \
  '{expected_task_version:$task_version,
    expected_lifecycle_version:$lifecycle_version,
    idempotency_key:$key,reason:null}')")"
EXECUTION_ID="$(jq -er '.admitted_execution_ids[0]' <<<"$LAUNCH")"
```

If `admitted_execution_ids` is empty, read `GET "/tasks/$TASK_ID/dispatch"` and
resolve the reported blocker: unassigned or ineligible Actor, paused Agent,
unprepared Workspace, unsatisfied dependency, or Task block. The dispatcher
does not pick an arbitrary Role member.

```bash
while :; do
  EXECUTION="$(request GET "/executions/$EXECUTION_ID")"
  STATUS="$(jq -er '.status' <<<"$EXECUTION")"
  case "$STATUS" in
    completed|failed|cancelled|stalled) break ;;
    *) sleep 1 ;;
  esac
done
if [[ "$STATUS" != "completed" ]]; then
  printf 'Execution %s ended with status %s; stop before completing or integrating the WorkUnit.\n' \
    "$EXECUTION_ID" "$STATUS" >&2
  exit 1
fi
jq '{id,status,actor_ref,role,work_unit_id,harness_session_id,workspace_id,summary}' \
  <<<"$EXECUTION"
request GET "/executions/$EXECUTION_ID/logs" | jq .
```

The Execution snapshots its Actor, role, WorkUnit, profile/routing and any
HarnessSession. Repository executions bind the exact isolated Workspace;
non-repository executions have `workspace_id: null`. A completed Execution
leaves an open WorkUnit `awaiting_acceptance`; accept or integrate it
explicitly. If Provider Start may have taken effect but its result is uncertain,
do not retry it automatically. Inspect the exact Execution and follow the
explicit recovery path in
[the API reference](api.md#executions-and-harnesssessions).

## 10. Review, validation, gates, integration, and closure

Execution completion does not complete its WorkUnit, advance TaskLifecycle, or
satisfy a Gate.

### 1. Confirm the exact Execution completed

Section 7 stops unless the response for `$EXECUTION_ID` is `completed`. A
failed, cancelled, stalled, or uncertain Execution cannot proceed to WorkUnit
completion or integration.

### 2. Read the current WorkUnit and version

The exact Execution in this example ran against the WorkUnit revision returned
in section 6:

```bash
WORK_UNIT="$(request GET "/work-units/$WORK_UNIT_ID")"
WORK_UNIT_VERSION="$(jq -er '.version' <<<"$WORK_UNIT")"
jq '{id,status,version,requires_integration}' <<<"$WORK_UNIT"
```

### 3. Mark that WorkUnit completed

This transition requires its completed Execution result SHA and any
dependencies to be satisfied:

```bash
COMPLETED_WORK_UNIT="$(request POST "/work-units/$WORK_UNIT_ID/status" "$(jq -cn \
  --argjson version "$WORK_UNIT_VERSION" \
  '{expected_version:$version,status:"completed"}')")"
jq '{id,status,version}' <<<"$COMPLETED_WORK_UNIT"
```

### 4. Integrate the exact Execution result

Use its exact ID and a stable key; retry this same request only with the same
key:

```bash
INTEGRATION_KEY="getting-started-$EXECUTION_ID"
INTEGRATION="$(request POST "/work-units/$WORK_UNIT_ID/integrations" "$(jq -cn \
  --arg execution_id "$EXECUTION_ID" --arg key "$INTEGRATION_KEY" \
  '{execution_id:$execution_id,idempotency_key:$key}')")"
jq '{id,outcome,source_sha,target_before_sha,target_after_sha}' <<<"$INTEGRATION"
```

### 5. Inspect the integration outcome

Only `success` proceeds through this example. `conflict`, `failed`, and
`rejected` require inspecting the exact record and an explicit recovery
decision; `running` is not terminal and must be reconciled before proceeding.
Integration does not complete other WorkUnits or close the Task.

```bash
INTEGRATION_OUTCOME="$(jq -er '.outcome' <<<"$INTEGRATION")"
case "$INTEGRATION_OUTCOME" in
  success) ;;
  conflict|failed|rejected|running)
    printf 'Integration outcome is %s; inspect the exact operation and resolve it before proceeding.\n' \
      "$INTEGRATION_OUTCOME" >&2
    exit 1
    ;;
  *) printf 'Unknown integration outcome: %s\n' "$INTEGRATION_OUTCOME" >&2; exit 1 ;;
esac
```

### 6. Read TaskLifecycle and Gates before any merge

```bash
request GET "/tasks/$TASK_ID/lifecycle" | jq .
request GET "/tasks/$TASK_ID/gates" | jq .
```

These reads are a preflight. A Gate evaluates its exact current policy and
input records; inspect the immutable GateEvaluation instead of inferring
success from a Review verdict or shell exit alone. A merge requires the exact
satisfied GateEvaluation through `POST /tasks/{id}/merge`; completing or
integrating this sample WorkUnit alone does not authorize a Task merge or
closure. A lifecycle transition that requires a Gate must carry that exact
evaluation and the current lifecycle version.

Review and deterministic validation are separate evidence paths. A Human
Review starts from the Task's Review surface or `POST /tasks/{id}/review-executions`;
the reviewer needs active membership in the Task's `reviewer` Role and must
supply the exact Ready Workspace, or `null` for a Workspace-free review.
`ValidationRun` and `Evidence` are distinct from ReviewReports. Current REST,
MCP, CLI, and web surfaces expose ValidationRuns for reading; this snapshot has
no public command to start one. Do not treat an Agent `validate` Execution as
deterministic test evidence.

For the endpoint fields, permissions, errors, and exact recovery contracts, see
[REST API](api.md), [CLI](cli.md), and the
[WorkUnit concept](concepts/work-units.md).

## Historical migration note

The V071–V076 Main/Project Agent migration narrative was moved out of this
operational guide and retained in
[historical V071–V076 notes](migration/history-v071-v076-project-os.md). It is
historical evidence, not current setup or runtime behavior.
