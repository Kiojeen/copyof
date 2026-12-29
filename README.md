# copyof

<p align="center">
  <img src="assets/icon.png" width="128" height="128" alt="copyof icon: a sheep and its exact copy behind it, on a violet tile">
</p>

`copyof` finds what you have more than once. It answers two questions:

- **Which files are duplicates?** Every file with the same content, in the entire system or in the places you choose, whatever the files are called.
- **Can this old folder go?** You find `project-old`, `project (2)` or a folder from an old laptop. `copyof` tells whether it is a full, old or partial copy of another folder, and lists what only it holds.

It only reads. It never deletes, moves or changes anything. The one file it can write is the list you export yourself.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/pictures/results-dark.png">
  <img src="docs/pictures/results-light.png" alt="The result in the copyof window. On the left the sets of equal files, each with a bar for the space it wastes. On the right the three places where an Arabic PDF lies, with the part of the path that differs in bold.">
</picture>

## Install

For Windows, Linux and macOS. Comparing histories needs `git`.

Download it from [Releases](https://github.com/Kiojeen/copyof/releases) and unpack it. The programs are not signed: on Windows choose **More info**, **Run anyway**. On macOS run `xattr -dr com.apple.quarantine copyof` in the folder where you unpacked it.

Or build it with [Rust](https://rustup.rs):

```
git clone https://github.com/Kiojeen/copyof && cd copyof
cargo install --path .
```

This installs `copyof` for the terminal and `copyof-ui`, the window. For the terminal alone, with far fewer packages to build: `cargo install --path . --no-default-features`. On Linux the window needs `pkg-config` and the development files of fontconfig (`libfontconfig1-dev` on Debian and Ubuntu) to build.

## The window

Start `copyof-ui`, or `copyof --ui`. It finds duplicate files:

- Search the entire system, or add the folders and drives you want.
- Choose the smallest file that counts, then watch the progress or cancel.
- Pick a set on the left. On the right is every place where the file lies, with the part of the path that differs in bold.
- Copy a path, show a file in its folder, filter by name or path, or export the result as CSV or JSON.
- "Not compared", below the list, shows what was left out and why.

<img src="docs/pictures/places.png" alt="The start screen of the copyof window. The choice is between the entire system and chosen places. Three places are chosen, one with an Arabic name, and only files of 1 MB or more count.">

The arrow keys move through the lists, Right and Left go from the sets to the copies and back. On a copy, Enter shows it in its folder and Ctrl+C copies its path. Comparing folders is done in the terminal.

## Duplicate files

```
copyof --files ~/Photos ~/Downloads          # inside and between these places
copyof --files --all                         # the entire system
copyof --files --all --min 20M               # only files of 20 MB or more
copyof --files D:\ --exclude "*.iso" --exclude D:\Games
copyof --files --full ~/Photos               # every set, not only the first 20
copyof --files --json ~/Photos               # everything, for other programs
```

```
$ copyof --files ~/Photos ~/Phone

17.7 MB wasted: 4 files of 5.9 MB each
  /home/me/Phone/DCIM/DSC_0192.jpg
  /home/me/Photos/2022/Trip/DSC_0192.jpg
  ...
```

- Every file that is not empty counts, unless you set `--min`.
- Files are compared by size, then by their first 16 KB, then completely. Two files are reported only when all of their content matches, by BLAKE3 hash.
- Names of the same file on the disk (hard links) are shown, but they are not duplicates and take no extra space.
- A file that changes during the search is not reported.

### What it leaves out

The result says what was left out, and why. A place you name is always searched, even when it is on this list.

| | |
| --- | --- |
| System and program folders, and the trash | Equal files are normal there, and removing one can break things. `--include-system` looks there too. On Windows: `Windows`, `Program Files`, the recycle bin and similar. On Linux: `/usr`, `/etc`, `/var/lib` and similar. On macOS: `/System`, `/Library`, `/Applications` and similar. |
| Build folders (`target`, `node_modules` and others), caches marked as such, and `.git` | Tools fill them. `--include-build` looks there too. |
| Files that are only in OneDrive, iCloud or a similar service | Reading them would download them. |
| Links and Windows junctions | They lead to files that are somewhere else. |
| Network drives and other file systems inside a place | Name them to search them. |
| Files and folders that cannot be read | They are listed. |

`--all` searches every local drive. On Windows it leaves out USB sticks, network drives, discs and virtual drives such as Google Drive. On Linux and macOS it includes every local disk that is mounted, also USB ones.

## Copies of folders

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

- **CAN GO**: every byte is also in the other folder, along with any git history.
- **LOOK FIRST**: everything compared is in the other folder, but something needs your eyes. The reason is listed.
- **KEEP**: it holds files or git history that no other scanned folder has.

If you delete every folder marked CAN GO, each file still has a copy left. Two copies never both get that mark because of each other.

```
copyof ~/Projects ~/Downloads     # inside and between these folders
copyof --min 20M ~                # only bigger folders (the default is 100K)
copyof --json ~/Projects          # full lists
```

It checks:

- File contents, not names or dates. Files that share a size and their first 16 KB are read in full.
- Git: commits, branches, tags, every stash, and staged changes. Git runs without hooks, and nothing set up inside a repository is run.
- Whether something else needs the folder: links into it, git worktrees and shared clones, or the project it is part of.

These are always mentioned and never count as safe: build folders (`target`, `node_modules` and others), links, unreadable files, files that are only in the cloud, and empty files the other folder does not have.

## Limits

- The automatic tests pass on Windows, Linux and macOS. The window was only tried on Windows so far.
- It knows only the places you name. "Only here" means nowhere else in them.
- A partial copy is found when at least half of its files are in one other folder.
- Permissions, extra attributes, alternate data streams and empty folders are not compared.
- Files inside `.git` that are not history, such as settings, are not compared. Submodule histories and LFS files are mentioned but not checked.
- On btrfs, APFS and similar, copies can share their space, so deleting one may free less than shown.
- A program can still expect a file or folder at its old path. `copyof` spots common project types, not all of them.
- At most four files are read in full at once, to be fair to hard disks. A whole system can still take a while.
- On Windows, a drive without a letter that is mounted in a folder is treated as a link. Name that folder to search it.

## Licence

[MIT](LICENSE). The window uses [Slint](https://slint.dev), which has its own licence.

[![Made with Slint](https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-whitebg.png)](https://slint.dev)
