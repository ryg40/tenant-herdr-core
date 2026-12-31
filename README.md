# herdr-core (`hc`)

## This repository is a fork

This repository is a fork of [herdrdev/herdr-core](https://github.com/herdrdev/herdr-core).
It publishes source only: it has no release builds and no default release service.
Report a bug of the fork in its [issues](https://github.com/ryg40/tenant-herdr-core/issues).
Report a security flaw of the fork through its [private vulnerability reporting](https://github.com/ryg40/tenant-herdr-core/security/advisories/new).
A flaw in upstream code goes to upstream, as [SECURITY.md](SECURITY.md) says.
Build and install hc from this source, as [Install](#install) says.

`hc` runs programs and coding agents in terminals that stay alive after you leave.
Agents can start other agents, send them work, and hear back; you can attach to any terminal and take over.

Core draws nothing. Use it from your shell, an agent, or your own app.

## Install

This fork has no default release service, so by default no install or update downloads from upstream.
Build hc from this source. You need:

- Rust; the checks of the fork pin 1.95.0 in [portable-checks.yml](.github/workflows/portable-checks.yml);
- Zig 0.16.0, which builds libghostty-vt from the Ghostty submodule in `vendor/ghostty`;
- [just](https://just.systems/) and a C linker for your OS; on Windows, the MSVC toolchain and Git for Windows' `sh`.

Without administrator rights, install Rust, Zig and just as [Build tools for one user](#build-tools-for-one-user) says.

```sh
git clone https://github.com/ryg40/tenant-herdr-core.git
cd tenant-herdr-core
git submodule update --init --depth 1
just install
```

> **Warning.** `just install` is an install, not only a build: it replaces the installed hc and restarts the running core.
> Running terminals keep running.

`just install` builds a release binary, installs it (`HC_INSTALL_DIR` overrides the folder) and restarts the core:
into `~/.local/bin` on Linux and macOS, into `%LOCALAPPDATA%\Programs\herdr-core` on Windows.
On macOS, the default PATH has no `~/.local/bin`: [add it](#put-hc-on-path-on-macos) one time after the install.
To build without an install, run `cargo build --locked -p herdr-core`; [CONTRIBUTING.md](CONTRIBUTING.md#setup) has the tools for the checks.
`distribution/install.sh` and `distribution/install.ps1` download only when `HERDR_RELEASES_URL` names a release service;
without it they stop before any download.

It builds for Linux and macOS on x86_64 and aarch64, and Windows on x86_64.
Upstream's Linux release builds are static (musl); a `just install` build links the system's C library.
On Windows, templates and quoted shell commands need `sh` on PATH, such as Git for Windows provides.

To update, run `just install` again, or `hc update --from FILE` with a build. Running terminals keep running.
`hc update` without `--from` downloads only when `HERDR_RELEASES_URL` is set; without it, it stops with an error before any download.
`hc update --version X` needs no address when this hc is already X or newer: it downloads nothing.
Updates and `hc server restart` keep the environment the core started with;
run `hc server restart --fresh` from a terminal outside Herdr to use that shell's
environment without ending programs. Stopping and starting also takes a fresh one.
The update from an older core to 0.1.19 uses the updater's environment once,
because older cores can't save it for the next core.

If saving fails, the restart still goes ahead with the launcher's environment.
Saved settings expire after three minutes and cannot carry over to another boot
on Linux or macOS. On Windows, a restart cut short by a fast reboot can reuse them
once. A plain SIGTERM keeps terminals and screens, but does not save settings.
The new launcher still chooses the session's location and, on macOS, whether it
starts from SSH or launchd.

See [security](docs/security.md) for the trust and signing details.

### Limit the build

`CARGO_BUILD_JOBS=2 just install` (or `cargo build -j 2`) limits Cargo and the number of Zig build steps that run at once.
The compiler that Zig 0.16 starts for each step still uses a thread for each core: `zig build` has no option that reaches it.
On Linux, `taskset` holds the whole build, Zig included, to the cores that you name.
`taskset -pc $$` prints the cores that your shell can use; name only cores from that list.
Build first, then install the finished build. The `&&` stops before the install when `taskset` or the build fails:

```sh
taskset -c 0,1 cargo build --release && just install
```

Do not put `taskset` before `just install`: the core that it restarts, and each terminal of that core, can keep the limit.
macOS has no such command, so there the Zig part of the build can use every core until it ends.

### Put hc on PATH on macOS

zsh reads `~/.zshenv` in every shell, also for `zsh -c` and `ssh <host> <command>`.
A login shell then runs `/etc/zprofile`, which puts the system folders first again, so `~/.zprofile` reads `~/.zshenv` one more time:

```sh
echo 'export PATH="$HOME/.local/bin:$PATH"' >>~/.zshenv
echo '. "$HOME/.zshenv"' >>~/.zprofile
```

Each of these commands must print the version of hc; the last one needs Remote Login on this Mac:

```sh
env -i HOME="$HOME" zsh -c 'hc --version'
env -i HOME="$HOME" zsh -lc 'hc --version'
ssh localhost 'hc --version'
```

### Build tools for one user

These steps put Rust, Zig and just into your home folder on Linux or macOS, and check the SHA-256 of each download.
You need `git`, `curl`, `tar` with xz support and a C compiler first.
On macOS the Command Line Tools provide them: `xcode-select -p` prints their folder.
If they are missing, an administrator installs them one time with `xcode-select --install`.

```sh
(
set -eu
case "$(uname -s)-$(uname -m)" in
Darwin-arm64)
  rust=aarch64-apple-darwin just=aarch64-apple-darwin zig=aarch64-macos
  zig_sum=b23d70deaa879b5c2d486ed3316f7eaa53e84acf6fc9cc747de152450d401489 ;;
Darwin-x86_64)
  rust=x86_64-apple-darwin just=x86_64-apple-darwin zig=x86_64-macos
  zig_sum=0387557ed1877bc6a2e1802c8391953baddba76081876301c522f52977b52ba7 ;;
Linux-aarch64)
  rust=aarch64-unknown-linux-gnu just=aarch64-unknown-linux-musl zig=aarch64-linux
  zig_sum=ea4b09bfb22ec6f6c6ceac57ab63efb6b46e17ab08d21f69f3a48b38e1534f17 ;;
Linux-x86_64)
  rust=x86_64-unknown-linux-gnu just=x86_64-unknown-linux-musl zig=x86_64-linux
  zig_sum=70e49664a74374b48b51e6f3fdfbf437f6395d42509050588bd49abe52ba3d00 ;;
*) echo "no steps for this system" >&2; exit 1 ;;
esac
check() {
  if [ "$(grep -c '' "$2")" != 1 ] || ! grep -Eqx "[0-9a-f]{64} [ *](\./)?$1" "$2"; then
    echo "$2 is not one full sum line for $1" >&2; return 1
  fi
  if command -v sha256sum >/dev/null; then out=$(LC_ALL=C sha256sum -c "$2")
  else out=$(LC_ALL=C shasum -a 256 -c "$2"); fi
  echo "$out"
  [ "$out" = "$1: OK" ] || [ "$out" = "./$1: OK" ]
}
mkdir -p "$HOME/.local/bin" "$HOME/.local/opt"
work=$(mktemp -d "$HOME/.local/opt/build.XXXXXXXX") || exit 1
trap 'rm -rf "$work"' EXIT
trap 'exit 130' INT TERM HUP
cd "$work" || exit 1
export TMPDIR="$work"

curl -fsSLO "https://static.rust-lang.org/rustup/dist/$rust/rustup-init"
curl -fsSLO "https://static.rust-lang.org/rustup/dist/$rust/rustup-init.sha256"
check rustup-init rustup-init.sha256 || exit 1
chmod +x rustup-init
./rustup-init -y --default-toolchain 1.95.0 --profile minimal

curl -fsSLO "https://ziglang.org/download/0.16.0/zig-$zig-0.16.0.tar.xz"
echo "$zig_sum  zig-$zig-0.16.0.tar.xz" >zig.sha256
check "zig-$zig-0.16.0.tar.xz" zig.sha256 || exit 1
tar -xf "zig-$zig-0.16.0.tar.xz" -C "$HOME/.local/opt"
ln -sfn "$HOME/.local/opt/zig-$zig-0.16.0/zig" "$HOME/.local/bin/zig"

curl -fsSLO "https://github.com/casey/just/releases/download/1.60.0/just-1.60.0-$just.tar.gz"
curl -fsSLO "https://github.com/casey/just/releases/download/1.60.0/SHA256SUMS"
grep "  just-1.60.0-$just.tar.gz\$" SHA256SUMS >just.sha256 || true
check "just-1.60.0-$just.tar.gz" just.sha256 || exit 1
tar -xzf "just-1.60.0-$just.tar.gz" -C "$HOME/.local/bin" just
echo "all three tools are installed"
)
```

Each check prints the file name and `OK`; a wrong sum, an incomplete sum file or a failed download stops the steps before that file is used.
The downloads go to a new folder in `~/.local/opt`, which the steps remove at the end.
Go on only when the last line is `all three tools are installed`.
Then put the tools on the PATH of this shell:

```sh
export PATH="$HOME/.local/bin:$HOME/.cargo/bin:$PATH"
```

The Zig sums are the `shasum` values of 0.16.0 in the [index.json of ziglang.org](https://ziglang.org/download/index.json).
`rustup-init` makes 1.95.0 your default Rust and adds `~/.cargo/bin` to the PATH in your shell files.
Then run the four commands of [Install](#install) in the same shell.

## Run it and come back

```sh
hc run cargo test                  # stream output and wait for it
hc run --bg --name web bun dev     # start it and return
hc ls                             # see live terminals
hc attach web                     # take over; Ctrl+\ detaches
hc read web --lines 100            # read without attaching
```

Closing your viewer does not end the program.
A waiting run checks in after 180 seconds by default, leaving the program running.
It prints the terminal's address so you can read it or wait again.

For a terminal you want to keep even if its program is lost, use `hc run --keep`.
Recovery starts a fresh shell, never reruns the task.
A normal exit or an explicit kill still ends it.

To show a lost kept program's last saved screen above the new shell, set
`restore_screen = true` in the same config.toml described below. It defaults
to false. Changes apply at the next recovery. A divider marks where the old
program ended; on Windows its screen is in history. `hc read` includes that
old output, so scripts reading it can match text from the lost program. Each saved screen
is consumed or discarded once, even with the setting off. A power cut that
saves nothing starts blank.

## Default shell

With no program, `hc run --bg` starts the machine's shell: `$SHELL` (or
`/bin/sh`) on Unix, PowerShell 7 on Windows if available, else Windows PowerShell.
Override it in `~/.config/herdr-core/config.toml` (Windows:
`%APPDATA%\herdr-core\config.toml`, or `$XDG_CONFIG_HOME/herdr-core/config.toml`
when set):

```toml
shell = ["nu"]
# Windows Git Bash (literal strings keep backslashes):
# shell = ['C:\Program Files\Git\bin\bash.exe', '--login', '-i']
```

The list is an executable followed by separate arguments, without extra path
quoting. It must contain a nonempty executable. Changes apply to the next new
shell or `keep` recovery, including recovery after a restart; no restart is
needed. Running terminals, explicit programs, and quoted command lines keep
their behavior. A bad setting reports a config error; a shell that cannot start
reports `spawn_failed`. Recovery stays pending and retries, with errors in
`core.log` (config) or `holder.log` (spawn); it never silently falls back to another shell.

## Draft wait

Sends and parent notes wait for you to send or clear an unfinished draft,
up to 60 seconds after your last key. hc counts the characters you type:
Enter, ctrl+c and ctrl+u end a draft, and backspace removes one character.
Only kitty or win32 key events let two plain Esc presses in a row set the
count to 0; only Esc releases and repeats may come between them. The draft
does not end: a send still waits the quiet pause after your last key. Three
other inputs also count as two presses:

- a held Esc with kitty keys, when the program asked for no event types;
- a held Esc with win32 keys, when a repeat comes with repeat count 1;
- a paste without paste marks that holds two Esc key records.

A core restart between the presses loses them. A legacy Esc alone does not
empty the count. In the same config.toml:

```toml
notes_quiet = 3 # seconds of quiet before a parent note
draft_wait = 60 # seconds a draft holds sends and notes; 0 keeps only the quiet pause
```

Both settings apply to the next delivery without restarting the core. Values must
be finite seconds that fit in a duration (a negative value means 0). If the config is invalid,
delivery uses defaults and logs the config error once in `core.log`.
Reverse sends allow at least the default 60-second draft hold.
A parent configured above 60 seconds can still outwait a child configured below
that parent's limit and cause its reverse send to time out.

`hc send --no-draft-wait` skips the quiet pause and the draft hold, so it can
submit your unfinished text together with the message. It still waits up to
200 ms after your Enter or clear.

The JSON of `hc send` says how long the core held it before typing (`held_ms`)
and which wait took most of that time (`hold_reason`: `settle`, `queue`,
`quiet`, `draft`, `gap`, or null when it did not wait). An error has neither,
and a machine with an older core leaves both out.

`hc send --if done --if-app myagent --if-record 'session=<id>' t3 "next"`
types only while the program reports `done` for the app `myagent` and a child
record `session` with that title. The core checks this as it starts to type.
With `done`, `--if-app` or `--if-record` it also reads what runs in front
then (Unix): a shell back in front refuses. A refusal exits 10
(`status_mismatch`) and types nothing; a blocked program exits 9 first.
`hc send --help` names the limits of these checks.

`hc type --if idle t3 "/review "` types text with no Enter, so that a person
can finish it and send it. It takes the condition options of `hc send`
(`--force`, `--if`, `--if-app`, `--if-record`), not `--no-draft-wait`,
`--wait` or `--timeout`, and refuses a control character. A reply means the
core checked the conditions, queued the text to the terminal's holder, and
staged the hold; `status` and `turn` are those at queue time. Read the screen
with `hc read` to see the text in the input. Sends to `t3` then wait (failing
with `draft_held`, exit 12, past `draft_wait`), parent notes stay pending and
retry, and `hc keys` containing Enter or `hc interrupt` whose stop key is
Enter fail with `draft_held` before sending any key. Guessed clears (`ctrl+u`,
`ctrl+c`, Esc Esc, erasing to zero) keep the hold. The hold ends only on a
person's Enter (viewer input), the end or replacement of the program (or its
shell back in front on Unix when typed past it), or `hc type --release t3`
(use `--release` only when you know the input is empty). A viewer that types
is a person for the core. A second `hc type` while held exits 13
(`draft_present`). After forwarding to another machine, a timeout or cancel
has an uncertain outcome (`unavailable`, exit 5): a second type gives
`draft_present` only while the hold is still active; read the screen before a
retry.

`hc keys --if-blocked question --if-app myagent --if-record 'session=<id>' t3 1`
presses keys only while the program reports `blocked` with that exact kind
(`status.kind`), that `app`, and those child records. The core checks all
given conditions one time as the first key goes out (with the same Unix
foreground check as `hc send`). A mismatch exits 10 (`status_mismatch`) and
presses nothing; an older core answers `needs_update` (exit 1). Without
condition flags, `hc keys` behaves as before. `hc keys --help` names the
refusal order and limits.

`hc keys --if-input-revision <n> t3 enter`, with `input_revision` from
`hc read --json t3`, presses only if no input reached the terminal since that
read, so not after a person moved the cursor. For 3 seconds after an input,
until the core received output after it queued that input (a focus report
needs none), and while a synchronized redraw is open, a read gives
`input_recent` and no `input_revision`: read again. That is no proof that the
program handled the input: `hc keys --help` names the limits.

An older core ignores the saved held-draft state across a planned restart,
so it does not keep the hold across a downgrade. Do not rely on a held draft
across a downgrade to an older core.

## Agents run agents

Give an agent `hc --skill`. It prints the agent docs in one read, including how to delegate, wait, report back, and clean up.

[Templates](docs/templates.md) give an agent a command and a role.
After saving the reviewer example from that page:

```sh
hc templates
hc run --bg --name review reviewer "Review src/x.rs. Read-only."
hc send review "Focus on the error path."
hc read review --lines 100
```

Agents started inside an hc terminal become its children.
They can report back with `hc send` and wait for their children with `hc wait --children all`.
The parent gets notes when a child needs attention or ends.
Children end with their parent unless started with `--outlive-parent`.
On Unix, ending a terminal hangs up its program and foreground job, rather than
hunting down detached programs. Programs deliberately detached with `nohup` or
`setsid` can keep running, including background servers (their ports stay busy).
An unexpected holder loss still uses inherited cleanup tokens to end abandoned
programs, including detached ones. Windows keeps its job-object cleanup.
Terminals kept alive through an update retain their old holder's behavior until
recreated.

## Every machine

```sh
hc machine add my-ssh-host --name box
hc run --on box --cwd /srv/app cargo test
hc attach box/t3
```

Use the address returned by your run, not the example's `box/t3`.
Programs and files stay on that machine. Your local core brings its terminals into the same list.
[Machines](docs/machines.md) covers SSH, custom connections, remote files, and reconnecting.

## Status comes from the program

An agent can say it is working, done, blocked, or in error through OSC 7501, the Program Status Protocol.
Core stores what it reports. It does not guess from screen text or recognize agent brands.
A program that does not report status has none.

Use `hc get review` for a snapshot or `hc events` to follow changes.

## Build your own client

`hc schema` prints the request/response API as OpenRPC with JSON Schema.
[The API docs](schema/README.md) cover connecting, terminal streams, events, and status.
Use `hc connect` to carry the protocol over stdin and stdout, including through SSH.

## Docs

- [Commands](docs/commands.md): generated from the binary's help.
- [Machines](docs/machines.md): work across machines.
- [Templates](docs/templates.md): reusable agent roles.
- [Security](docs/security.md): access, state, and updates.
- [API](schema/README.md): build a client.

For a quick lookup, run `hc --help` or a command's help, such as `hc run --help`.
For agents, use `hc --skill`.

## Build from source

You need Rust, Zig 0.16, and just. The checks of the fork pin the Rust version in [.github/workflows/portable-checks.yml](.github/workflows/portable-checks.yml).

```sh
git submodule update --init --depth 1
cargo build --locked -p herdr-core
just check
```

`just install` installs this checkout and restarts your core. Running terminals keep running. A running core keeps its environment; if none is running, the one it starts gets only the login's own variables (PATH, HOME, USER, SHELL, locale, SSH agent and markers, display, session paths; see `scripts/restart-core.sh`), never the rest of the build shell's.

`just docs` refreshes the command reference. `just docs-check` checks it and the examples; CI runs the same tests.

See [CONTRIBUTING.md](CONTRIBUTING.md) for contributor setup and checks.

License: [Apache-2.0](LICENSE). `hc --licenses` prints the included third-party licenses.
After a dependency change, regenerate them with `just notices`.
