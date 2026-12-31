# ADR-0021: Keep keys and databases private to the user

- **Status:** Accepted

## Context

The products write private keys and databases into the folder that the user
gives with `--location`. They left the permissions of most of these files to the
folder and the system. On 2026-12-24 the released programs did this:

| File | Windows, `C:\Users\<user>` | Windows, new folder on another drive | Linux, umask 022 |
| --- | --- | --- | --- |
| Certificate authority key (`local-ca.pem`; Azguard, Azbus, Azcipher, Azcrate, Azforge and the host) | private | **all local users read, all signed-in users change** | private |
| Token signing key of the host (`identity-key.p8`) | private | **the same** | private |
| Azguard's database: client secrets and signing keys | private | **the same** | **all local users read** |
| Azcipher's database: secrets, keys and certificates | private | **the same** | **all local users read** |
| Azbus's database: messages | private | **the same** | **all local users read** |
| Azuifer's databases: queue messages, table rows, blob metadata | from the code: private | from the code: the same | **all local users read** |
| Azforge's repositories | private | **the same** | follow the umask |
| Azforge's grants, which hold only hashes of tokens | from the code: private | from the code: the same | from the code: private |

macOS works like Linux. The official images of Azcrate and Azcipher create
`/data` for their own user only, so a new named volume is private there. A
folder mounted from the host has the host's permissions.

Someone who can read `local-ca.pem` can sign certificates that the user trusts.
Someone who can change the public certificate beside it (`<product>-ca.pem`,
`ca-cert.pem`) can put in their own, which the user then trusts. Only people with an account on the same computer are concerned, but
that includes shared build machines.

## Decision and scope

**The folder comes first.** On Windows, the usual permissions of a folder on
another drive let every signed-in user add files. They can put a file where the
product expects one, or rename a file before it is protected. They can't delete
or replace a file that is protected already. No rule for single files closes
that completely, so:

- A data folder that the product creates is private on Windows, with everything
  in it. If someone put a file into it in the moment before that, the start fails. On Unix it gets the usual permissions, with which others can't change it.
  Azuniverse's own data folder stays private on Unix too.
- A temporary folder that the product makes for itself is made private as well.
  Under a service account it lies where every user can add files.
- A folder that exists stays as it is, because the user chose it and may share it.
  If others can add or rename files there, the product warns at every start and
  gives the exact command that stops them. For the root of a drive, and for a folder
  like `/tmp`, it advises a folder of its own instead.

**Then the files.** `azuniverse-runtime` gets a small module for all crates and
products:

| Function | Does |
| --- | --- |
| `prepare_data_dir(path)` | Creates or checks the data folder, as above |
| `write_private_file(path, bytes)`, `write_new_private_file(path, bytes)` | Writes a key or token that only the user can open. The second never replaces a file |
| `write_public_file(path, bytes)` | Writes a certificate that others may read but not change |
| `create_private_temp_dir(prefix)` | Creates a temporary folder that only the user can open |
| `keep_private(path)`, `keep_private_or_warn(path)` | Tightens an existing file or folder |
| `keep_database_private(path)` | Tightens a SQLite database with its `-wal` and `-shm` files |

`azuniverse-tls`, `azuniverse-identity` and `azuniverse-store` call them at every
start, so files from earlier versions are tightened. Products write
`<product>-ca.pem` themselves and have to use `write_public_file`. Azuifer opens its
databases itself, and Azforge keeps repositories, so these two need more calls.

**Who keeps access.**

- *Unix:* only the owner. The mode can't tell a shared file from umask 022, and
  on macOS the usual group holds all local users.
- *Windows:* the current user, the file's owner, the system and administrators,
  plus every account or group that has access by name, also through the folder.
  Only groups that hold everybody are removed: Everyone, Authenticated Users,
  Users, Guests, Domain Users and similar. The user is added by name, because a
  file made in an administrator's terminal belongs to the group Administrators,
  and the same user must be able to read it later in an ordinary terminal. The
  owner stays, so a start as a service or administrator doesn't lock out the
  user who made the file.

**How a file is written.** Under a temporary name, open to nobody else, not even
for renaming. It gets its permissions before its content. Then it is closed,
renamed and read back. If the content isn't ours, someone swapped the file, and
the start fails. A public certificate that is mounted as a single file, for example into
a container, can't be replaced on Unix. It is written in place. A key never is.

**SQLite's side files.** A clean stop deletes them, so someone who can add files
could put theirs there before the next start. In a folder where others can do that,
on Windows and while the store holds its lock, an empty log and the index are deleted
and created again. A log with content, after a crash, loses access by name that the
database doesn't have, and gets the user as its owner. If another program has a side
file open, the start fails and names the file. In a private folder it deletes them
too, but goes on if it can't, so a database viewer can stay open. If the database cannot
be opened for writing, startup fails before creating, deleting or changing any side files.

On Unix, SQLite creates them with the mode of the database. A program that has the
database open would lose its changes if they were deleted. So only an empty one goes, and
only if this user can open the database but not that file: 0.3.9 could leave those behind.
Side files are tightened only if the database could be. For a new database,
SQLite writes only its first page before the files are protected.

**How on Windows.** The module runs `icacls` from Windows' own folder, and `whoami`
for the user's ID. It looks at the result afterwards, because `icacls` reports
success even when an entry stayed.

**When it can't be done**, for example on a drive without permissions or when
another account owns the file, the product starts and logs a warning at every
start that names the file and the reason. `icacls` reports success on FAT and exFAT
and changes nothing, so such a drive is recognized by its missing access list. The
start fails in five cases: a new folder can't be closed to others although the drive
stores permissions, someone put files into a new folder, someone swapped a file while it was written, another
program has a side file open in a folder where others can add files, and, as before,
others can read the certificate authority's key on Unix.

**Log files stay as they are.** The user chooses their place, often so that another
program can read them. In the products' code we found no tokens, secrets or message
contents in log lines. They do contain addresses, paths, names of queues, tenants
and audiences, and a hash of issued tokens.

**Certificates need the real time.** Azguard, Azbus and Azcrate passed the test
clock to the certificate code. With the clock in 2040, clients refuse the
certificate at once, and the next start with the real time fails. Those
products must pass the real time. The message for an authority that isn't valid
yet, or no longer, says which file to delete.

## Alternatives and consequences

- **A crate for Windows permissions.** `winsafe` is maintained but can't set
  them. `windows-permissions` and `windows-acl` could, but had no release since
  2021. The others are a few months old, with one release or one author.
- **Call the Windows API ourselves.** Rejected: it needs `unsafe`, which this
  workspace forbids.
- **`icacls /restore` with a list of our own.** Works only for administrators.
- **Change an existing folder without asking.** It would close every gap at once.
  Rejected: the folder may hold other things or be shared on purpose, and a path
  such as the root of a drive must never be changed. The warning gives the command.
- **Protect only single files.** Our first version. Rejected after a review got
  around it in three ways: swapping a new key before it was protected, planting
  SQLite's log, and replacing the public certificate.
- **Refuse to start when a file can't be protected.** Rejected: folders on USB
  drives or network shares would stop working in a patch release.
- **A new package for this module.** Rejected: every product already uses
  `azuniverse-runtime`, and a new package must be published by hand first.

Consequences:

- On Unix, a second container or account that reads a database as a different
  user loses access. It has to run as the same user.
- On Windows, another account can't read the public certificate in a folder that
  the product created. Create the folder first to share it, or copy the certificate.
- People with a data folder on another drive see the warning until they run the
  command, or copy the folder into their user folder and use the copy. A folder moved on
  the same drive keeps its permissions.
- A database log with content that someone put into the folder before it was private
  keeps access by name. It goes away at the next clean stop.
- As long as others can add files to the folder, two gaps stay: a file that they
  put there before the first start, and a database log with false content that
  they put there after a clean stop.
- Who opened a file before it was protected can use it until they close it. On
  Windows, the start that protects the file notices this and warns. On Unix nothing
  does. A public certificate that can't be replaced because it is open, and has the
  right content already, is kept.
- On Unix, 0.3.9 could close an empty log to another user whose program still has it
  open. If the user who starts next can open the database, that log is deleted, and
  what the other program writes afterwards is lost.
- The warning can only name the user as the product sees it. With the default rootless
  Podman mapping, the warning says to use `podman unshare`, also for the `chmod` alone
  if the folder belongs to a user other than 0 in the container. Custom Podman or Docker
  user mappings must be checked first. If the product's user can't be determined, the
  warning tells the operator to check ownership instead of suggesting a command.
- On Windows, someone who opened a new folder before it was closed to others may
  still be able to redirect it while it is empty.
- Tightening doesn't undo what happened before. Who shares the computer with
  people they don't trust should delete `local-ca.pem`, stop trusting the old
  certificate, trust the new one, and replace stored secrets. The release notes
  say so.
- `azuniverse-tls`, `azuniverse-store` and `azuniverse-identity` now depend on
  `azuniverse-runtime`. No product gets a new package. The publishing order
  changes: the runtime goes before these three.
- A start takes longer on Windows, because each check runs a program for about
  50 ms. An existing database in a private folder needs two of them in a row, in
  a folder open to others about five. The first version of this change, with
  fewer checks, added 0.1 s and 0.3 s on a busy PC.

## Verification criteria

The decision fails if any of these is false. Windows tests give a folder the
permissions of a new one on a second drive, and an account of the system stands
in for another user.

- A new key, and a new database with its side files, can't be opened by Users or
  Authenticated Users, nor by others on Unix. That also holds after a clean stop
  and a second start.
- A file from an earlier version is tightened at the next start, with its content
  unchanged.
- An account with access by name keeps it, whether through the file or the folder.
- While a file is written, nobody can open, rename or delete it. A file that was
  swapped before the end is refused.
- Others can read a public certificate where the folder lets them, but not change it.
  One that they put there is replaced.
- Side files that someone put beside the database don't keep their access. The
  content of a log stays.
- A file beside the database with permissions that can't be read doesn't stop the
  protection.
- A folder in which others can add files gives a warning, and its command, run
  unchanged, ends the warning and makes the old files private, also if the folder has
  an entry of its own for everybody. A folder that others can only read gives none.
  The warning for a drive has no command.
- A file or an account that someone added to a new folder before it was private
  stops the start or loses its access. A link in its place stops it. Another folder
  in its place stops it or loses the other account's access.
- A side file that another program has open stops the start in an open folder, and
  doesn't in a private one.
- A user who can't open the database doesn't create or delete side files, and the next
  start by the user who can works. On Unix, nobody deletes a side file with content.
- On Unix, the command in the warning doesn't lock out a product whose folder belongs to
  another user.
- A public certificate that is mounted as a single file is written, whatever it held. If
  it can't be written, the error names it. A key is never written into such a file.
- A link is never reported as private.
- A new folder works for every account, also for the built-in Administrator and Local
  Service, whose names Windows shortens, and where the folder above doesn't name them.
- A temporary folder has mode 700 on Unix.
- A file whose permissions can't be changed gives a warning with its name and the
  reason.
- With the test clock in 2040, an HTTPS client accepts the certificate, and the
  next start with the real time works.

## Acceptance

Accepted on 2026-12-31. The platform part shipped in 0.3.9, with the shared-folder,
mounted-certificate and rootless Podman fixes in 0.4.0 (#139, #140). The
`private_files` tests run on Linux, macOS and Windows in CI. Product adoption is
tracked per product: Azcipher adopted the calls in 0.2.6; the others adopt them as
they move to 0.4.0.

## Rollout and rollback

Ships in v0.3.9. Products get the protection of keys and databases when they update
their pin. In the same update, Azguard, Azbus, Azcrate and Azcipher create their data
folder with `prepare_data_dir` and temporary ones with `create_private_temp_dir`, and
write their public certificate with `write_public_file`. The first three change the
time.
Azuifer and Azforge add their own calls. The release notes start with who should
act.

Going back to an earlier version works: the tightened files stay readable for
the same user.
