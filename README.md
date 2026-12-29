# copyof

You find `project-old`, `project (2)` or a folder from an old laptop. Can it go, or does it hold something that exists nowhere else?

`copyof` answers that. It finds folders that are full, old or partial copies of another folder, and lists what only they hold. It only reads. It never deletes, moves or changes anything.

```
$ copyof ~/Projects ~/old-laptop

/home/me/old-laptop/shop  (41.2 MB, 312 files)
  KEEP: 309 of 312 files are also in /home/me/Projects/shop, but some things are only here
    1 changed, the other folder has a newer version:
      src/cart.rs
    1 changed, THIS folder has the newer version:
      src/print.rs
    1 missing in the other folder:
      notes.txt
    ! 1 git stash(es) only here
```

## Answers

- **CAN GO**: every byte is also in the other folder, along with any git history.
- **LOOK FIRST**: everything compared is in the other folder, but something needs your eyes. The reason is listed.
- **KEEP**: it holds files or git history that no other scanned folder has.

If you delete every folder marked CAN GO, each file still has a copy left. Two copies never both get that mark because of each other.

## Install

Needs [Rust](https://rustup.rs), and `git` to compare histories.

```
git clone https://github.com/Kiojeen/copyof && cd copyof
cargo install --path .
```

## Use

```
copyof ~/Projects ~/Downloads     # inside and between these folders
copyof --min 20M ~                # only bigger folders (the default is 100K)
copyof --json ~/Projects          # full lists
```

## What it checks

- File contents, not names or dates. Files that share a size are read in full.
- Git: commits, branches, tags, every stash, and staged changes. Git runs without hooks, and nothing set up inside a repository is run.
- Whether something else needs the folder: links into it, git worktrees and shared clones, or the project it is part of.

These are always mentioned and never count as safe: build folders (`target`, `node_modules` and others), links, unreadable files, and empty files the other folder does not have.

## Limits

- It knows only the folders you name. "Only here" means nowhere else in them.
- A partial copy is found when at least half of its files are in one other folder.
- Permissions, extra attributes and empty folders are not compared.
- Files inside `.git` that are not history, such as settings, are not compared. Submodule histories and LFS files are mentioned but not checked.
- On btrfs and similar, copies can share their space, so deleting one may free less than shown.
- A program can still expect a folder at its old path. `copyof` spots common project types, not all of them.
- Linux and other Unix systems only.
