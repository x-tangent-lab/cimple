# The runner of the CI

CI runs on a machine of ours. GitHub's own runner program is registered with this repository only, takes one job at a time, and waits when the machine is off.

Each job runs as the user who set the runner up, with everything that user can reach, and does what the workflow of the pull request says. That is acceptable only while the repository is private and every author is trusted.

## What the machine needs

- Linux on x86-64, with `git`, `rustup` and the system library `libicu`.
- Outgoing HTTPS to GitHub. Nothing listens for incoming connections.
- A key of that user that reads, over SSH, the private repositories that crates are fetched from. Cargo fetches them with the `git` of the machine, as `.cargo/config.toml` says.

## Where it is

- `~/actions-runner/cimple` holds the program and its work. The checkouts are in `_work`, and what cargo builds stays in `_work/cimple/cimple-target` from one run to the next. Deleting that folder makes the next run build everything again.
- `~/.config/systemd/user/cimple-runner.service` is its service. It belongs to the user and needs no root.

## Every day

```sh
systemctl --user status cimple-runner    # Is it running?
journalctl --user --unit cimple-runner   # What did it do?
systemctl --user stop cimple-runner      # Runs wait until it starts again.
systemctl --user start cimple-runner
```

## Set one up

1. Download the Linux x64 archive of the latest release of [actions/runner](https://github.com/actions/runner/releases), check it against the checksum in the release notes, and unpack it in `~/actions-runner/cimple`.
2. Register it from that folder, with cargo in the `PATH`, which the runner records for its jobs:

   ```sh
   export PATH="$HOME/.cargo/bin:$PATH"
   ./config.sh --unattended --name cimple-runner \
     --url https://github.com/x-tangent-lab/cimple \
     --token "$(gh api --method POST repos/x-tangent-lab/cimple/actions/runners/registration-token --jq .token)"
   ```

3. Write `~/.config/systemd/user/cimple-runner.service`:

   ```ini
   [Unit]
   Description=GitHub Actions runner for the cimple repository
   After=network-online.target

   [Service]
   WorkingDirectory=%h/actions-runner/cimple
   ExecStart=%h/actions-runner/cimple/bin/runsvc.sh
   KillMode=process
   KillSignal=SIGTERM
   TimeoutStopSec=5min
   Restart=on-failure
   RestartSec=30

   [Install]
   WantedBy=default.target
   ```

4. Start it now and at every boot. The second command lets it run while the user is logged out.

   ```sh
   systemctl --user enable --now cimple-runner
   loginctl enable-linger
   ```

## Remove it

```sh
systemctl --user disable --now cimple-runner
cd ~/actions-runner/cimple
./config.sh remove --token "$(gh api --method POST repos/x-tangent-lab/cimple/actions/runners/remove-token --jq .token)"
rm -r ~/actions-runner/cimple ~/.config/systemd/user/cimple-runner.service
```
