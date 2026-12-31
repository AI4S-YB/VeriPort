# Execution environments

[中文操作指南](execution-guide.zh-CN.md) · [Migration and acceptance record (Chinese)](execution-acceptance.zh-CN.md)

These commands require a build with the execution environment features. Check `veriport env --help` on the client and `veriport worker --help` on the service. Use matching builds. This guide covers the current source tree and its local preview packages. The version string alone cannot identify an older build with different capabilities.

## Choose where each step runs

| Preset | Edit | Schedule | Build and test | When the editor disconnects |
|---|---|---|---|---|
| `local` | Local | Local | Local | Local work needs its host |
| `windows-linux` | Local | Local | Linux over SSH | An accepted worker job can finish. Dispatch resumes when the scheduler returns |
| `hosted` | Local source checkout or server Agent | Linux | On the scheduler or a separately configured Linux worker | The server runs the queue, pausing for required decisions |

Choose the independent evaluator separately on the scheduling machine. For strict evaluation use a restricted account with a sandbox on the same Linux machine, or use another controlled machine. Assess actual account, key and data separation before trusting results. A working SSH connection alone establishes connectivity.

On Windows extract the entire ZIP, open `bin\veriport-ui.exe` or add its `bin` to PATH. Use Git for Windows, Windows OpenSSH and the selected coding agent for local authoring. A remote build needs no Windows Rust installation, linker or WSL. A direct terminal invocation of `cargo` still runs where that terminal is open.

## Check where commands run

Open **Setup → Local tools** or run `veriport doctor` for the authoring OS, architecture, shell, Python 3, uv, Windows WSL availability and proxy status. Python and uv get short startup probes. Store placeholders are skipped. Listing WSL distributions does not start one. These optional tools do not gate remote builds.

Check the project's route with `veriport env show`. In `veriport env check`, the execution host reports `reference_tools` when supported. Check package and wheel compatibility separately. Direct shell and file tools run on the agent host. For Linux dependencies use an authorized worker or a separate checkout under the WSL home directory. Keep a single writer for each project.

Create `target/veriport-tmp` for disposable files and share the same relative path between tools. Cleaning build caches removes this directory. Keep lasting metadata under `references/`. On Windows the guard flags ambiguous paths such as `/tmp`, `/mnt/c/…` and `/c/…` in native file tools and recognized inline Python and Node file accesses. Bash-only temporary files still work.

Local agents inherit the proxy variables set when VeriPort starts. Setup displays only their presence. If neither spelling of `NO_PROXY` is set, loopback addresses bypass the proxy by default. If Windows snapshots fail with a batch wrapper, set `$env:VERIPORT_GIT = (Get-Command git.exe).Source` in the PowerShell window used to launch the app. This affects that shell and its children only.

In the extracted Windows package, `scripts\start-native-git.cmd` ignores the custom Git override for that desktop instance only. Opening `bin\veriport-ui.exe` directly preserves it.

For a new project, `veriport init` tests the selected Git executable with a temporary commit and worktree in the project's parent directory. If the check fails, verify write access to the parent and Git worktree support before retrying. If Git is missing, initialization can still create the project files. Install Git for snapshots and milestone branches. Use `veriport history` to confirm the first snapshot. VeriPort recognizes old Windows wrappers that only strip extended path prefixes and forward arguments to a literal `git.exe` path. It runs that executable directly and preserves custom wrappers with other behavior.

On the desktop, **Retry succeeded** marks a failed command or read path only after the same operation starts again and succeeds within the same delegation. The original failure remains available. A different path or tool leaves the earlier entry unchanged.

## Provision Linux

Install the matching CLI and its plugin directory. Building the CLI from source requires the repository's Rust toolchain and `cargo build --locked --release -p veriport-cli`. Give each service its own account and private workspace. On build and evaluation services provide Rust, Cargo, a linker, sh, offline dependencies and any approved reference executables. Verify that bubblewrap can actually create namespaces. For example, for a build service have the administrator install a wrapper like this in a protected location.

```sh
#!/bin/sh
set -eu
umask 077
export PATH="/opt/veriport/bin:$HOME/.cargo/bin:/usr/local/bin:/usr/bin:/bin"
export VERIPORT_SERVICE=development
export VERIPORT_HOME="$HOME/.config/veriport"
export VERIPORT_WORKER_ROOT="$HOME/private/build"
export VERIPORT_WORKER_SANDBOX=required
export VERIPORT_REFERENCE_DIR="/opt/approved-reference"
unset SSH_AUTH_SOCK
cd "$VERIPORT_WORKER_ROOT"
exec /opt/veriport/bin/veriport worker
```

Create the root in advance, owned by the service account with mode 0700. Restrict its dedicated SSH public key with `restrict,command="/opt/veriport/build-wrapper"`. Use separate entries and credentials for each role. Use system SSH aliases and independently verified known_hosts entries. Batch sign-in must work. The client runs a fixed `veriport worker` command and sends framed requests through stdin. It disables agent forwarding and requires strict host checking. Plain text login banners on stdout break the protocol. Keep credentials outside projects. An absolute `VERIPORT_SSH_CONFIG` selects a dedicated OpenSSH config.

Build jobs are stored under the worker root. Set limits with `VERIPORT_WORKER_PARALLEL`, `VERIPORT_WORKER_CPUS`, `VERIPORT_WORKER_MEMORY_MB`, `VERIPORT_WORKER_DISK_MB` and `VERIPORT_WORKER_TIMEOUT`. Process limits and periodic directory checks do not enforce aggregate quotas. Use cgroups or a container and disk quotas where needed. Require `VERIPORT_WORKER_SANDBOX=required` when the build account must isolate project code. Verify that server policy lets worker processes outlive the SSH session.

## Run from Windows

Use `-C <directory>` before a subcommand or run inside the project. In the desktop or Web application, choose a preset in Setup, check the roles and review file paths. The Run page displays job progress, logs and diagnostics.

```powershell
veriport env configure windows-linux --execution lab-builder --platform linux-x86_64 --evaluator lab-evaluator --sandbox required
veriport env check
veriport env preview --for test
veriport env authorize <review> --for test
veriport test
veriport build --detach --id trial-0001
veriport jobs status trial-0001 --wait
```

Replace `<review>` with the digest from the preview after checking the destination, paths, hashes, total bytes and exclusions. `env check` checks connectivity and capabilities without sending source files. The `agent_problems` field covers missing agent tools and model gateways. Check `worker_sandbox` for the enforced development policy. A value of `required` needs a successful `isolation_tested` probe. Build and test commands do not require a model. Leave out `--evaluator` until you need independent evaluation.

Settings and reviewed paths are kept under `VERIPORT_HOME`, by default `~/.config/veriport`. Approval covers later edits to the same paths for that project, role and destination. Review new paths and changes of destination again. Scopes select files. Permissions for overlapping paths for the same role and destination are shared. A default preview selects source and sealed public development evidence. Other scopes include `build`, `test`, `eval`, `crosscheck`, `dry-run`, `bench`, `capture --input tests/fixtures/demo`, `validate --milestone M1`, `evaluation` and `hosted`. The full archive limit is 256 MiB and 50,000 entries. Never embed secrets in source files.

Declare extra files in `tests/acceptance/candidate.yaml` using `build_inputs`, `unit_fixtures` and `executable`. Test an empty build directory before migrating. The CLI identifies missing conventional Cargo inputs. Dynamic reads in build scripts still need manual review. Look up an interrupted request with `veriport jobs list` and `veriport jobs status <id>`. Use `veriport jobs cancel <id>` and check for confirmation. A completed job can contain a failed compilation. A stale result cannot approve a changed snapshot. Reconcile an unknown state before a new attempt.

## Evidence and verification

Run `veriport prepare M1 --file tests/acceptance/cases/m1.yaml` with one `--file` for each case or probe declaration. Review validation inputs, run `veriport validate --milestone M1` and let the supervisor run `veriport seal --milestone M1` after handoff. Use new capture paths, including for repeated measurements. A portable reference uses an approved name from `VERIPORT_REFERENCE_DIR` and separate `{input}` and `{out}` arguments with `capture --replayable`. The recorded hash binds subsequent replays to that program. A public case with metamorphic relations needs such a capture when it runs on another host: relations that were not tried on the reference cannot be sealed. On the computer that made the capture, any captured command can be repeated. These runs use paired measurements on one host. Historical measurements from a known different host or platform cannot supply ratios. Use v2 for strict evaluation of projects that predate host metadata.

Use `veriport eval` for development. Merge checks, `crosscheck` and `bench` follow the execution profile. For disputed checks use `veriport finding checks`, `veriport finding link F0001 --check "<id>"` and `veriport raise "question"`. Only the researcher can decide. An accepted review finding does not accept every linked failure.

### Shared files in acceptance commands

For a public case, `bash {input}/../normalize.sh` names a single script beside its input directory. A command such as `rustc tests/fixtures/tools/driver.rs` can share a public Rust driver across cases. Use literal paths and simple filenames. `prepare` includes the named files in the manifest. After sealing, the evaluator checks their hashes and stages them with each input, including transformed inputs. It does not copy the whole parent directory or discover additional files imported by a driver. Keep reference outputs separate.

For a complete cross-check, run every probe on at least its declared input count. A reference timeout leaves the run incomplete, even if the two implementations agreed under `adjudicate: always`. Rerun the affected probe before closing any findings, then run the full set. VeriPort preserves earlier reproductions. When the reference found a difference, VeriPort checks the reduced input against the reference again and keeps the original example if the same outputs no longer differ. If no adjudication was possible, check the finding before using `expected/` because it can contain the peer's output.

For filenames containing spaces, use a YAML block scalar and quote the filename in the shell. This works for cases and probes.

```yaml
run: |-
  cp {input}/reads.txt {out}/'two words.txt'
```

For compatibility, a double-quoted, single-line `run` field also preserves explicit shell escapes in paths such as `{input}/two\ words.txt`. Bare spaces still separate arguments. A cross-check dry run exercises the reference command only. Test the candidate command too.

### Scientific controls from other milestones

If M1 needs controls from M4 and M6, keep the original milestone on each case. The validator prepares separate public control manifests for M4 and M6. Each additional case must include `science`, use an input under `tests/fixtures/` and reference results under `tests/oracle/`. Save ordinary cases, holdout declarations and probes for each milestone's regular handoff. Prepared manifests only participate when explicitly selected.

```powershell
veriport prepare M4 --file tests/acceptance/cases/m4-controls.yaml
veriport prepare M6 --file tests/acceptance/cases/m6-controls.yaml
veriport validate --milestone M1 --with-controls M4,M6
```

For remote validation, first include the same `--milestone M1 --with-controls M4,M6` selection in `veriport env preview --for validate` and the corresponding authorization. Inspect the validation output. Any `conflicts` block sealing. Even without conflicts, `reference_alerts` produce a nonzero exit code. Check the original definition, hand calculation and recorded output. Preserve genuine reference discrepancies. After review, the supervisor can separately run `veriport seal --milestone M1 --with-controls M4,M6`. Sealing rechecks and publishes the selected evidence together, retaining its original ownership. M4 and M6 still need their remaining cases in new files.

### Public checks and independent acceptance

Researchers can move a technical question from an older project to the timeline with `veriport route-question Q5 --kind engineering`. Use `--kind evaluation` for submission prerequisites and `--kind research` to restore a question. The original row and ID remain intact. This records no ruling. Decided questions and questions controlling a paused implementation cannot be moved. Edited or duplicated rows resurface for review.

Use bounded probes to distinguish a slow reference from a confirmed loop. Preserve the original timeout capture. For a confirmed loop, test for a prompt, explicit error in the port, no successful output and normal behavior on nearby inputs. A watchdog timeout is a failure of the port. Have the researcher review any change to locked behavior before adopting it.

While provisioning the independent evaluator, continue public development, `veriport eval`, merges and cross-checks. Collect requirements for private data in `validation/holdout-request.md`. Use `veriport raise --kind engineering "build failure, evidence path and next action" --milestone M1` for technical work and `veriport raise --kind evaluation "evaluator to confirm holdout version"` for a submission prerequisite. Both write timeline events visible in `veriport log` without creating pending decisions. Omit `--options`.

Before marking a milestone passed, check that the signed submission covers the current code and required holdouts and satisfies the contract. If locked evaluator settings need to change, the researcher reviews all material that would be locked, runs `veriport relock` in person and synchronizes the evaluator. Repeat affected checks.

For v2 acceptance the researcher sets `veriport/evaluator.yaml` **before approval**. The following names are examples.

```yaml
public_keys: ["replace with the evaluator's public key"]
ssh: lab-evaluator
remote: study-demo
policy_version: 2
sandbox: required
platform: linux-x86_64
holdout_version: blind-v1
```

Use a separate restricted wrapper with `VERIPORT_SERVICE=evaluation` and different home and worker roots. Run `veriport keygen` once as the evaluation user. Provide only the public key to the project. Place the evaluator's private `holdout/`, a version identifier in `.holdout-version` and the approved contract digest in `.trusted-contract` under `$VERIPORT_WORKER_ROOT/study-demo`. After approval the researcher independently verifies the `contract` value from `veriport env identity`. A submission cannot grant itself trust. Prepare offline Cargo dependencies, optionally in a dedicated `VERIPORT_OFFLINE_REGISTRY`. Keep credentials out of all mounts.

Review and authorize `--for evaluation`, then run `veriport submit` and `veriport report --gate`. Check the trusted key, policy, platform, input digests, case coverage and holdout version. Only paired runs on the evaluator can supply strict performance comparisons. If an administrator supplies an isolated VM or container launcher via `VERIPORT_DEDICATED_RUNNER`, both the approved policy and the profile can select `none` for the built-in sandbox. This mode still requires the external isolation probe. The [Chinese guide](execution-guide.zh-CN.md) specifies the launcher interface and service setup. Never use the test runner fixture for production.

## Hosted scheduling

Use one Linux scheduling account, service root and canonical project per service. Configure and authorize downstream workers **on the scheduler**, with its own SSH keys. Install the agent, plugin and a reachable model gateway there for autonomous Agent runs. The server must not depend on an editor's loopback gateway or forwarded key agent.

The [service installation example](execution-guide.zh-CN.md#服务器配置) includes a restricted SSH wrapper and a user systemd service. Set `VERIPORT_SERVICE=scheduler`, `VERIPORT_SCHEDULER_PROJECT`, `VERIPORT_WORKER_ROOT`, `VERIPORT_SCHEDULER_PORT` and `VERIPORT_SCHEDULER_MANAGED=1`. Run `veriport hosted serve` under the service manager. Permit local forwarding only to that loopback port and the fixed worker entry point. A hosted login permits researcher actions. Restrict these keys accordingly. Check logout persistence and service restart before relying on unattended execution.

Start with an empty directory on the editor. Keep `veriport hosted connect` open when using the Web session. Its one-use link expires in five minutes. Run the other commands in another terminal in the same directory.

```powershell
veriport env configure hosted --scheduler lab-scheduler
veriport env check
veriport hosted connect
veriport hosted checkout
veriport env preview --for hosted
veriport env authorize <review> --for hosted
veriport hosted push
veriport hosted schedule --id demo-run-001 --steps build,test
veriport hosted status demo-run-001 --wait
```

Use `--milestone M1` for checkout and scheduling on an open branch. Use separate working directories for different branches. Review the file list before explicitly enabling deletions with `--delete`. On conflicts, retrieve a fresh copy in a new directory and reconcile changes. An interrupted transfer with `pending.json` requires review of both saved archives before further edits. Disconnecting the tunnel leaves queued work active. To cancel use `veriport hosted cancel <id>` and verify any separately dispatched worker IDs as well.

## Existing projects

Run `veriport audit --json` and `veriport recover --dry-run` first. Both are read-only. A non-zero audit status signals a migration blocker. Inspect `evaluation_only` and `review` even when the status is zero. Preserve the original project, Git refs, all open worktrees, original lock, reports, signed records, settings, vault, job history and scheduler state in protected backups.

If a Windows project reports a missing `.git/objects`, stop writers, back up the project and run `veriport recover --git --dry-run`. Only after confirming an interrupted initialization of an empty repository should the researcher run `veriport recover --git --apply`. It preserves HEAD, configuration and existing project files, adds an object directory and exclusion rules, and records the current state as the first snapshot on `veriport-snapshots`. Check it with `veriport history`. Recovery refuses existing refs, indexes, custom configuration or other Git metadata. To recover lost commits, preserve the original checkout and consult your backups.

`veriport backup-evidence --to ../public-backup` requires a new directory and exports verified public objects plus a manifest. It excludes private holdouts and does not replace a full backup. Use `veriport audit --from ../public-backup --json` to check coverage. On a disposable copy, preview and then deliberately apply `veriport recover --from ../public-backup --apply`. Only byte-identical originals can be restored. Run `veriport check` and compare the lock and reports with the originals. If any original is missing, keep the blocker and consult the researcher. Never relock to repair damage. To roll back restore the pre-upgrade backup into a separate location with one designated writer.
