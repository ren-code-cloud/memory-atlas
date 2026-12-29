# Verified local backup procedure

Use before every project mutation. Evidence in previous milestones: `docs/implementation/MA-IMP-03B-R2-BACKUP-AND-INTEGRITY.md`.

## Destination

A unique sibling directory, never inside the project:

```text
../memory-atlas-backups/<MILESTONE>-preimplementation-YYYYMMDD-HHMMSS/
```

Never overwrite or modify an earlier backup.

## Inventory

Include relevant tracked, untracked and ignored project source, instructions, documentation, manifests, lockfiles, tests and configuration.

Exclude only generated or unsafe content:

- `.git` internals, `target`, `node_modules`, build caches.
- Virtual environments and package caches.
- Runtime databases (`.sqlite3`, `.sqlite`, `.db`, WAL and SHM).
- Live user data and memory repositories.
- Secrets, `.env` files, private keys and certificates.
- Unrelated generated artifacts.

Ignored source or documentation is still included. Do not exclude a file merely because Git ignores it.

Do not follow filesystem links outside the intended inventory.

## Procedure

1. Record Git branch, HEAD and working-tree status.
2. Enumerate included files by manual recursion.
3. Compute byte length and SHA-256 for each source file.
4. Copy every file with its relative path.
5. Write a TSV manifest: `path`, `bytes`, `sha256`, sorted by path.
6. Independently recompute every destination hash and length.
7. Recompute source hashes to detect concurrent change.
8. Compare source and destination file counts and total bytes.
9. Write a verification report with the verdict.

## Failure handling

If any destination file is missing or mismatched, if any source changed during the copy, or if counts or bytes differ, stop before implementation and report the exact failure.

## Git safety

Do not stash, reset, checkout, clean or restore the working tree. Do not use destructive Git operations.

## Final recheck

At the end of the milestone, re-read the whole manifest and confirm 0 mismatches and 0 missing. Compare the workspace to the manifest and classify every added, modified, relocated or removed file.
