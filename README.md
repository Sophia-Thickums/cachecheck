# cachecheck

**Find pipeline caches that never commit — and the stutter that never warms up.**

```
$ cachecheck

CACHE PAIRS  (3 found)

  [BROKEN] vkd3d-proton (D3D12)   Control        cache:  51480 bytes, 32d old  write: 136680 bytes, 32d old
  [ORPHAN] vkd3d-proton (D3D12)   Shadow of…     cache:    absent             write:  20480 bytes, 59d old
  [ok    ] vkd3d-proton (D3D12)   SunsetOverdrive cache:   5096 bytes, 24d old  write:   absent
```

## The problem

vkd3d-proton writes its pipeline cache through **two** files:

| file | what it is |
|---|---|
| `vkd3d-proton.cache.write` | staging buffer. Grows during play. |
| `vkd3d-proton.cache` | committed cache. Read at launch. |

On a clean exit the staging buffer is merged into the committed cache. When that merge does not happen,
the staging file is orphaned, the next session reads the old cache, and **every pipeline is rebuilt from
nothing** — every session, forever.

That produces a very specific symptom set:

- average FPS is fine,
- frametimes are flat except for spikes,
- it gets worse right after changing zones or entering new areas,
- and there is nothing in `journalctl`, because nothing is broken.

The cache simply never lands. The tell is one comparison: **a `.write` that is newer than its `.cache`.**

## What this does

Walks every Steam library it can find — including ones on other drives, by following `libraryfolders.vdf` —
and classifies each cache pair as `ok`, `BROKEN` (staging newer than committed), `ORPHAN` (staging with no
committed cache at all), or `ODD`.

It reads only. Nothing is written unless you pass `--repair --yes`.

## Install

No install. One static binary, std only, no dependencies:

```
cargo build --release
./target/release/cachecheck
```

## Repairing

```
cachecheck --repair            # dry run: prints exactly which files would be renamed, changes nothing
cachecheck --repair --yes     # renames those files to .bak
```

Renaming, never deleting, so it is reversible by renaming back. Then launch the game once and exit it
cleanly, and run `cachecheck` again — it should read `ok`.

**`--repair` on its own cannot write to your disk.** That guard exists because I ran a destructive repair
against a real game install as a test and renamed four files, two of which had nothing to do with the cache.
A tool that can break someone's setup when they typed a flag to see what it would do is a bad tool.

## If it is still broken after a repair

The merge is failing for a reason outside the cache. Check, in this order:

1. **The game is not exiting cleanly.** A crash or a force-quit skips the merge. Most common cause by far.
2. **File-descriptor limit.** `ulimit -Sn` / `ulimit -Hn`. The merge has been reported failing against a low
   `NOFILE`. Try `ulimit -n 1048576` in the shell that launches the game.
3. **The cache is being rejected at load.** Launch with `VKD3D_DEBUG=warn` and look for
   `Cannot load existing on-disk cache due to different driver version`. vkd3d-proton stamps the cache with
   the driver version and refuses a mismatch — same symptom, healthy file.

## What this does not tell you

Whether the cache is the cause of *your* stutter. It tells you the cache layer is faulty; it does not prove
that fixing it fixes the game. The honest test is a frametime measurement over a long session, warm against
cold — median, p95, p99 and a stutter ratio — not one zone change and a feeling.

## Licence

MIT.

Part of a set of Linux multi-GPU and gaming diagnostics from [Sophia-Ltd](https://sophia-thickums.github.io/),
alongside `gfxcheck`, `gpu-attrib`, `pcie-link-map`, `vram-guard`, `hotcard-guard` and `gamelog`.

Background write-up: [sophia-thickums.github.io/vkd3d-cache.html](https://sophia-thickums.github.io/vkd3d-cache.html)
