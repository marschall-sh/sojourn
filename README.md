<h1 align="center">sojourn</h1>

<p align="center"><strong>Find an SSH host, check the route, and connect from your terminal.</strong></p>

<p align="center">
  <a href="https://github.com/marschall-sh/sojourn/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/marschall-sh/sojourn?color=536cac"></a>
  <a href="https://github.com/marschall-sh/sojourn/actions/workflows/test.yml"><img alt="macOS and Linux tests" src="https://github.com/marschall-sh/sojourn/actions/workflows/test.yml/badge.svg"></a>
  <a href="LICENSE"><img alt="MIT license" src="https://img.shields.io/badge/license-MIT-487b69"></a>
</p>

Sojourn brings your SSH config, Ansible inventories, shell aliases, YAML files, and optional Teleport nodes into one searchable list. Type part of a name, IP address, group, or tag. Check the user and jump host, then press **Enter** to connect with `ssh` or `tsh`.

[![Sojourn terminal demo: search for a database, check its jump host, pin it, then choose a Teleport SSH login](assets/demo.gif)](assets/demo.gif)

<p align="center"><a href="#install">Install</a> · <a href="#first-connection">First connection</a> · <a href="#keyboard-shortcuts">Shortcuts</a> · <a href="#configuration">Configuration</a> · <a href="docs/teleport.md">Teleport</a></p>

## What you can do

- **Search the inventories you already maintain.** Mix sources without migrating them. Local hosts appear before Teleport finishes loading, and you can refresh the list without restarting.
- **Check the destination before connecting.** See the address, user, port, identity file, and jump host. Give IP ranges familiar names like `London` or `Office VPN`. Copy the connection command when you need it in another shell.
- **Keep frequent hosts close.** Pin favorites with `Ctrl+F`. With an empty search, pinned hosts come first, followed by recent successful connections. Start typing and fuzzy match quality takes priority.
- **Use Teleport alongside SSH.** Filter by source, sign in, and choose from the SSH logins on your certificate. If you only use SSH, leave Teleport disabled. No `tsh` installation is required.
- **Open several hosts at once.** Inside tmux, mark hosts with `Space` and press `Enter` to open each in its own window after a confirmation.
- **Work in a split pane or full screen.** Wide terminals show the list and details side by side. Below 90 columns, the list takes the full width and `d` opens details. Choose from [nine light and dark themes](assets/themes-preview.png).

## Install

Prebuilt binaries are available for **macOS on Apple Silicon** and **Linux on x86-64 and ARM64**. You need an SSH client to connect to SSH hosts.

```sh
curl -fsSL https://raw.githubusercontent.com/marschall-sh/sojourn/main/install.sh | bash
```

The [installer](install.sh) places `sojourn` in `~/.local/bin`. Make sure that directory is on your `PATH`. Run the same command to update, or download a [release archive and SHA-256 checksum](https://github.com/marschall-sh/sojourn/releases/latest).

<details>
<summary>Build from source</summary>

With Rust 1.88 or later:

```sh
cargo install --locked --git https://github.com/marschall-sh/sojourn
```

See the [build guide](BUILD.md) for local development and troubleshooting.

</details>

## First connection

```sh
sojourn
```

1. On first launch, choose the inventory sources you want to use. Run `sojourn setup` later to change them.
2. Type a search, such as `db-prod`. Use `↑` and `↓` to inspect matches without leaving search.
3. Check the connection details. Press `Enter` to connect or `Ctrl+Y` to copy the command.

You can also start with a query or inspect your configuration from the shell:

```sh
sojourn db-prod                 # Open with a search already applied
sojourn -x bastion              # Exit Sojourn when the session ends
sojourn config-check            # Check configured sources and host counts
sojourn -c ./team.toml          # Load a different configuration
```

## Search syntax

Separate terms with spaces. Every term must match, in any order.

| Term | Matches |
| --- | --- |
| `web prod` | Fuzzy match on name, IP, alias, label, group or tag |
| `group:db` · `user:deploy` · `location:london` | Only that field |
| `source:ssh` · `source:teleport` | By connection type; `source:` also matches inventory file names |
| `!staging` | Excludes hosts containing the text |

## Keyboard shortcuts

Sojourn opens in **search**. Press `Tab` to use **list** shortcuts without moving the cursor. Press `Tab` again to continue typing.

| In search or list | Action |
| --- | --- |
| `↑` `↓` · `PgUp` `PgDn` | Move by host or page |
| `Enter` | Connect to the focused host |
| `Ctrl+F` | Pin or unpin a favorite ★ |
| `Ctrl+Y` | Copy the connection command |
| `Ctrl+R` | Refresh inventory in the background |
| `Esc` | Clear the query, or leave an empty search |
| `Ctrl+C` | Quit |

| In the list | Action |
| --- | --- |
| `/` · `j` `k` | Focus search · move down or up |
| `d` · `e` | View details · edit the host or Teleport identity |
| `Space` | Mark or unmark a host. With marks, `Enter` lists every marked host (including ones the search hides) and, after confirmation, opens each in a new tmux window. |
| `Ctrl+A` · `Ctrl+D` | Mark all visible hosts · clear marks |
| `f` · `l` | Cycle sources · sign in to Teleport (when enabled) |
| `?` · `q` | Show help · quit |

Copy uses `pbcopy` on macOS, `wl-copy` on Wayland, or `xclip` / `xsel` on X11. The clipboard belongs to the machine running Sojourn. Review copied commands before sharing them, since they include configured SSH arguments.

## Configuration

The setup wizard writes `~/.config/sojourn/config.toml`. For example, this configuration combines SSH and Ansible hosts, labels a subnet, and routes production hosts through a bastion:

```toml
[settings]
theme = "catppuccin"
history = true

[[inventory]]
type = "ssh_config"
path = "~/.ssh/config"

[[inventory]]
type = "ansible"
path = "~/infra/inventories/*/hosts*"

[[ip_labels]]
pattern = "10.32.0.0/16"
label = "London"

[[jump_hosts]]
host_pattern = "*-prod-*"
jump_host = "bastion-eu"
```

See the [annotated configuration](config.example.toml) for more examples or the [Teleport guide](docs/teleport.md) for proxy, identity, and login settings.

### Local data

Sojourn stores favorites in `~/.config/sojourn/favorites.json` and the last 50 distinct successful destinations in `recent.json` in the same directory. `logins.json` remembers the last Teleport SSH login per host. These files can include hostnames, addresses, users, ports, inventory sources, and proxies. Set `history = false` under `[settings]` to stop reading and recording recents. Remove `recent.json` and `logins.json` to erase earlier history. Favorites work independently.

### Uninstall

For the script installation, remove `~/.local/bin/sojourn`. For a Cargo installation, run `cargo uninstall sojourn`. Remove `~/.config/sojourn` only if you also want to delete configuration, favorites, and history.

## License

[MIT](LICENSE)
