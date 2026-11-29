# Restoring

To restore the **latest backup** into a separate folder, with the repository configured in `tools/backup.sh`:

```bash
restic -r "$HOME/Personal/Projects/Backups/tilefab" restore latest \
  --tag tilefab \
  --target "$HOME/Desktop/tilefab-restored"
```

Restic asks for the repository password.

To pick a specific backup, list the snapshots:

```bash
restic -r "$HOME/Personal/Projects/Backups/tilefab" snapshots
```

Then replace `latest` with the snapshot ID you want.
