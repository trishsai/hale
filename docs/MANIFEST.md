# Manifest format

A manifest lists what every file in one protected folder should contain. You get one per folder when you export a report (`manifest <number> <folder name>.b3`), and one is stored inside every managed backup so it can be checked on a computer that has never seen Backproof.

It is plain UTF-8 text, one file per line, sorted by path:

```
13949ab7a8548383aa89c3813869c897c1c4f8a84e3b93ad304d4dee70056fa1  2023 Lisbon/IMG_4021.mov
```

- 64 lowercase hexadecimal digits: the [BLAKE3](https://github.com/BLAKE3-team/BLAKE3) hash of the file's contents (32 bytes, default mode).
- Two spaces.
- The path relative to the folder, with `/` between parts on every system. Names keep the Unicode form the file system reported.
- If a path contains a backslash or a line break, the line starts with `\` and those characters are written `\\`, `\n` and `\r`.

This is the format of the `b3sum` tool, so you can check a folder without Backproof:

```sh
cd "/path/to/a/copy"
b3sum --check "/path/to/manifest 1 Photos.b3"
```

The hash is the current *recorded* version: what the file contained at the last check you accepted. A changed file that Backproof flagged and you have not reviewed keeps its earlier hash. Files marked as deleted on purpose, and files found only in a copy, are left out.

A manifest is not signed. It shows that contents match, not who wrote it.
