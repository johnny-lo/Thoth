# Setting up a machine

Open a terminal in the repository you want work done in and type:

```
thoth setup
```

It goes through the accounts, this repository, its checks and the Claude Code plugin in order, and
asks before each change. See [setup](../commands/setup.md). The rest of this page is the same thing
by hand.

## Log in to each account

```
thoth profile login --harness claude-code                          # the first Claude account: claude-a
thoth profile login --harness claude-code --label "pro account"    # the second: claude-b
thoth profile login --harness codex                                # codex-a
thoth profile login --harness antigravity                          # agy-a
thoth profile list
thoth profile check claude-a
```

Each `login` picks a profile id, makes the account's own folder, sets the CLI's environment variable
for it, opens that CLI's own login screen in the same terminal, and registers the profile once the
CLI itself says you are logged in. When a login has expired, run `thoth profile login claude-a`.

- The folder is `profiles/ID` in the state directory. agy keeps its own
  `~/.gemini/antigravity-cli` instead, so one machine user has one agy account.
- You never type `CLAUDE_CONFIG_DIR` or `CODEX_HOME`, and Thoth reads no login file: it asks the
  CLI's own status command.
- Not logged in when the CLI closes: nothing is registered and the command exits 1. Run it again;
  the folder is reused.
- It needs a real terminal. Claude Code's `!` and pipes are not one, and Thoth refuses there.

The flags, the id rules and the refusals are in [profile login](../commands/profile-login.md). To
register a folder you logged in to yourself, see [profile add](../commands/profile-add.md).

## Register the repository

Once per repository, from anywhere inside it:

```
thoth init
thoth doctor
```

[doctor](../commands/doctor.md) changes nothing; it checks the state directory, the CLIs, each login,
this repository, its checks, the settings and the plugin, and prints a fix for what is wrong.

On Linux, Thoth also needs a systemd user session; see [platforms](platforms.md).

To see a whole round without any account, run `thoth demo` ([demo](../commands/demo.md)).
