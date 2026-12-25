# MrTrial

[日本語](README.ja.md)

**Check a GitHub repository before you install it, and try it in a throwaway container.**

MrTrial is a small macOS app (with a CLI) that reads a repository's README and setup files, asks Claude what it does and what looks risky, and lets you run its install command inside [Apple Container](https://github.com/apple/container) instead of on your Mac.

The window, the CLI messages and the AI evaluation are in Japanese when your Mac is set to Japanese, and in English otherwise (`MRTRIAL_LANG=ja|en` overrides).

![MrTrial showing a Scrutiny result: what a plugin adds, and its install command (demo data)](docs/images/scrutiny-en.png)

## What it does

1. **Collect** repository URLs or Claude Code `/plugin marketplace add` lines, or search GitHub, read each README, and pick from the results.
2. **Fetch** the README, manifests, install scripts and license through the GitHub API. Nothing is executed.
3. **Evaluate** with Claude: what you can do with it, what you need to start, where it runs, install candidates and risks. Quotes are checked against the fetched files. This first pass is called **Glance**.
   For a deeper look, **Scrutiny** also reads the settings and description files (`.mcp.json`, `skills/*/SKILL.md`, `commands/*.md`, `agents/*.md`) and lists the components a plugin adds. It does not read the code. In the window, a **Scrutinize** button appears when a Glance result has unread settings or description files. **Re-evaluate** on a Scrutiny item fetches those files again before showing the plan.
4. **Try** an allowed install command in a container, after you approve the exact command in Terminal (the screen is short; press `d` for every command and note). The container is deleted afterwards.
5. **Run it on a sample file** in the container after installing, and look at what comes out (see [below](#try-it-with-a-sample-file)).

It can also show the README in the window and translate it into your Mac's language.

## Requirements

- A Mac with Apple silicon, **macOS 26 or later**
- [Apple Container](https://github.com/apple/container/releases), started with `container system start` (needed only for step 4). The outbound-traffic control was built and checked against **1.8.0**; older versions are not checked
- [Claude Code](https://claude.com/claude-code) CLI (`claude`) and an Anthropic API key
- To build: Rust, and Swift from Xcode

Tested with macOS 27.2, Claude Code 2.1.346, Swift 6.4.2, and Apple Container 1.8.0 (outbound-traffic control: checked on a real machine with `pip` only so far) or 1.4.1 (the rest).

## Download

Get the signed and notarized DMG (Apple silicon) from [Releases](https://github.com/MR-TABATA/MrTrial/releases), open it, and drag MrTrial to Applications.

## Build and run

```bash
git clone https://github.com/MR-TABATA/MrTrial.git
cd MrTrial
cargo build --release
cd app && swift build -c release && .build/release/MrTrial
```

## API key

Click the key button (or press ⌘,) to register, replace or delete your key. It is stored in the macOS Keychain and passed to the core only when you evaluate or translate.

The command line reads it from the `ANTHROPIC_API_KEY` environment variable instead.

## Command line

```bash
alias mrtrial="$PWD/target/release/mrtrial"   # run at the repository root

mrtrial add https://github.com/owner/repo     # register
mrtrial fetch                                 # read files from GitHub
mrtrial eval                                  # calls Claude (asks first)
mrtrial fetch --depth 2                       # Scrutiny: also read settings and description files
mrtrial eval --depth 2                        # Scrutiny: evaluate them (asks first)
mrtrial plan                                  # which install commands can run
mrtrial run <item-id> --pick <n>              # run in a container (asks in Terminal)
mrtrial run <item-id> --pick <n> --sample     # install, then process a sample file
mrtrial run <item-id> --pick <n> --allow pip   # open the hosts of the tools you name (uvx, pip, npm, github), for this run only
mrtrial report                                # Markdown report
```

## Try it with a sample file

This is for seeing whether a tool works, not only whether it installs. MrTrial replaces the input in the README's usage example with a small bundled sample (text, CSV, PNG or PDF) and runs it inside the container.

- For now it covers **Python CLIs installed with pip that take one file**.
- **A sample run needs pip selected** (the window picks it from the install command; on the command line pass `--allow pip`; see "Before you trust it"). Without it, all outbound traffic from the container is closed and the install step fails.
- The README needs a usage example. Examples that need an API key or a GPU, run a local script (`python convert.py`) or need a shell are shown as "can't try", with the reason.
- Only the sample file (read-only) and one output folder are passed into the container. You cannot pass your own files.
- MrTrial does not judge whether it worked. Open the files it produced and see.
- After the container is deleted, the output is copied to `~/.mrtrial/sample-runs/<n>/results/`. Only regular txt, md, json, csv, png, jpg, jpeg, gif and pdf files are copied (up to 100 files, 20 MB each).
- Items evaluated earlier need to be evaluated again to get a usage example.

## Before you trust it

- **All outbound traffic from the container is closed except what is needed or what you select** (each run gets its own isolated network). The window picks the destinations from the install command (for example `pip`) and shows them (GitHub is opened only when the command has a `github.com` URL or a `github:` reference, or is `docker build` / `docker compose`). On the command line nothing is opened without `--allow`, so installs fail. Your files, environment variables and secrets are not passed into it. Services this Mac listens for on all interfaces (such as AirPlay) can still be reached from the container.
- **`--allow` opens only the hosts of the tools you name, for that run only**: `uvx` and `pip` open `pypi.org` and `files.pythonhosted.org`; `npm` opens `registry.npmjs.org`; `github` opens `github.com` and `codeload.github.com`. Exact names, port 443 only. They go through a proxy on this Mac, and every allowed and denied request is recorded. There is no button for anything else (for example, image registries), so those stay closed. The approval screen lists the hosts before you answer.
- **Anything can be sent to a host you open, and the proxy sees only host names, not the contents.** An opened host is trusted as a whole: a program running in the container can send data to it as freely as it can fetch from it. In a sample run, the hosts are open only while installing, and closed while the program runs, except when a command in the run phase is itself `uvx` (it fetches and runs in one step); then only `pypi.org` and `files.pythonhosted.org` stay open. Selecting `uvx` alone does not keep anything open.
- **Files from a sample run were made by the program you are checking.** Open them as you would any file from an unknown source.
- **The evaluation can be wrong.** A repository can contain text written to mislead an AI. Treat the result as a reading aid, and read each command before you approve it.
- Only some files are read (up to 12 for Glance and 40 for Scrutiny, both up to 100,000 bytes per file and 400,000 bytes in total). Files left out because of a limit are listed by name. The program's source code is not reviewed. Scrutiny looks for the files above only at the repository root, so plugins nested inside a marketplace repository are not covered.
- Containers cover Python, Node.js, uv and Docker based installs. Projects that need API keys or an outside service usually cannot be verified end to end.

## Docker commands

`docker run`, `pull`, `build` and `docker compose up`, `pull`, `build`, `run` run on a Docker daemon **inside** the Apple Container VM made for that run. You don't need Docker on your Mac.

- Privileges inside that VM are widened so the daemon can start. No folder or Docker socket from your Mac is passed in.
- For `build` and `compose`, the repository is cloned into the VM first, which needs **GitHub** selected. Preparation steps such as creating `.env` are not done.
- **No button opens an image registry**, so downloading images from inside the VM is blocked in this version (see "Before you trust it").
- The `docker:dind` image stays on your Mac. Images inside the VM are deleted with it.

## What leaves your Mac

| When | Where | What |
|---|---|---|
| Fetch, search | `api.github.com` (unauthenticated, 60 requests per hour) | repository name or your search words |
| Evaluate, translate (only when you ask) | Claude, through `claude` | text of the fetched files, or the README |
| Viewing a README | GitHub image hosts; other hosts only after you click | image requests |
| "Web reviews" links | Google, in your browser | repository and owner name |
| Trying in a container | image registries (to pull the image, from your Mac); from inside the container, only the hosts of the tools you select, through a proxy on this Mac that records every request | whatever the program in the container sends to those hosts |

Fetching takes one request per file, so Scrutiny of a repository with many files can use most of the hourly limit on its own. If you hit it, wait and fetch again.

Evaluation and translation are billed to your Anthropic API key.

## Where data is stored

`~/.mrtrial/` (records in `try.db`). Deleting the folder removes them. Inputs and results of sample runs are in `sample-runs/`. Container images stay until you remove them with `container image rm`.

## License

[MIT](LICENSE)
