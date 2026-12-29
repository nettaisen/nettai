# Working on content

Each game's content is Luau in its own repository, checked out here as a git submodule:

| Folder | Repository | What it is |
| --- | --- | --- |
| `content/exe4` | [nettaisen/exe4](https://github.com/nettaisen/exe4) | Battle Network 4 |
| `content/exe5` | [nettaisen/exe5](https://github.com/nettaisen/exe5) | Battle Network 5 |
| `content/exe6` | [nettaisen/exe6](https://github.com/nettaisen/exe6) | Battle Network 6 |
| `content/exelib` | [nettaisen/exelib](https://github.com/nettaisen/exelib) | Support code the games share |
| `content/nettai` | (this repository) | The engine's API declarations (`core.d.luau`) |

Clone with `git clone --recursive`, or run `git submodule update --init` in an existing clone or a new worktree.
The content model is described in [design/content-model-v2.md](design/content-model-v2.md), and how content is
released in [design/content-deployment.md](design/content-deployment.md).

## Checking content

```sh
cargo run -p nettai-content-check                      # every pack: types, lints, requires, depends.lock
cargo run --release -p nettai-content -- check exe6    # a game's assets, extracted from the ROMs, against its content
```

`nettai-content-check` type-checks each pack against its declarations (the engine's API in
`content/nettai/core.d.luau`, then its support packs', then its own), lints it, and checks that its manifests and
requires name only modules that exist, that a pack requires only itself and the support packs it uses, and that each
game's `depends.lock` names its support packs' commits. It needs no ROMs. `nettai-content check` reads the ROMs from
`$NETTAI_ROMS` (see the README).

## Custom assets

A game can have backgrounds, sprites and songs of its own, beside the ones extracted from its ROMs: pictures as
indexed PNGs in the GBA's colors, songs as MIDI files (with WAV recordings for instruments). One given the name of
a ROM asset replaces it wherever that name is used (a reskin). A game's backgrounds, music and sprites' looks are
presentation, so they are stated in three files of its folder, not in its modules, and changing them alone is a patch
version ("Versions", below): `backgrounds.toml` (the background its link
battle stages are drawn on, those its link battles pick one of at random, and each background's music),
`music.toml` (the battle themes a player may pick, and songs of its own) and `sprites.toml` (sprites of its own,
and the ROMs' sprites timed otherwise). A background is 16 colors, each side a multiple of 8 pixels:

```toml
# content/exe6/backgrounds.toml
[backgrounds.my-stage]
file = "backgrounds/my_stage.png"   # its path in the game's folder
scroll = [16, 8]
music = "virus-battle"              # one of music.toml's themes
```

`speed_up = 120` has the scroll start still and reach its speed in 120 frames, and `frames = [8, 8, 8]` with
`loop = true` animates it: the PNG is that many pictures stacked top to bottom, each shown for its frames (each
picture may use its own 16 colors). To offer it in the background pool, name it in the game's `locales/en.toml`
under `[backgrounds]`. `nettai-content check` then loads it with the game's assets.

A sprite is a sheet of equal cells, one per frame in the order its animations list them, color 0 clear, with each
frame's duration in steps:

```toml
# content/exe6/sprites.toml
[sprites.drone]
file = "sprites/drone.png"              # 6 cells: the first animation's 4, then the second's 2
frame = [32, 32]                        # each cell's size (left out: one row of cells)
origin = [16, 30]                       # where the object stands in a cell (left out: the bottom middle)
shadow = "sprites/drone_shadow.png"     # optional: drawn on the ground under it
animations = [{ frames = [4, 4, 4, 4], loop = true }, [3, 3]]
```

Modules name it as they name the ROMs' sprites, `asset.sprite("drone")`. A sprite's timing is how it is drawn and
nothing else: the battle counts an object's sprite's steps (`me.sprite.steps`), and an action that waits for an
animation states that animation's length itself (`if me.sprite.steps >= OPEN_STEPS then`). So an entry with
`animations` alone retimes a ROM sprite, without changing anything a battle does:

```toml
[sprites.explosion]
animations = [[3, 3, 3, 3, 3, 3]]       # as many animations and frames as the ROM's
```

A song is a MIDI file played on the instruments of one of the game's songs, read the way the GBA's mid2agb reads
one (a program change picks that song's instrument of that number), stated in the game's `music.toml`:

```toml
# content/exe6/music.toml
themes = ["virus-battle", "boss-battle", "my-theme"]   # what a player may pick as a battle's music

[songs.my-theme]
file = "music/my_theme.mid"
voices = "virus-battle"                               # the ROMs' song whose instruments it plays on
```

A background plays it with `music = "my-theme"` in its `backgrounds.toml` entry (a background's music is one of the
themes). Markers named `[` and `]` in the MIDI file make it loop. To use recordings of your own, put them in place
of programs:

```toml
[songs.my-theme.instruments.41]
file = "music/strings.wav"
key = 69
loop = 1024
envelope = { release = 200 }
```

where `key` is the note the recording sounds at (60 is middle C) and `loop` the sample it loops back to. The details are in [design/asset-formats.md](design/asset-formats.md) §7 and §8.

## Chip art

The HD chip art setting draws the chips' pictures as the Legacy Collection has them redrawn. A game's recipe says what
each chip's is (`extract/redrawn.luau`): one of the collection's, or another chip's in this one's colors. Only art that
the collection has none of, and that nothing it has can be made into, is a file of the game's:
`chip_art/<chip's key>.png` in its folder (`content/exe5/chip_art/phoenix.png`), 504 by 432, in full color. Changing one
is a patch version. `nettai-content check` checks that each is a chip's and of that size.

## Portraits

`portraits.toml` in a game's folder says which of the Legacy Collection's illustrations is each navi's and form's, the
part of it shown (of a navi's, where its head is: it has one picture, and each place shows as much about the head as it has
room for), and what a list of Crosses or Souls calls each form. (The recipe says where the groups it
names are: `extract/redrawn.luau`, with the patch cards' scans and the Crosses' faces.) A navi they have no whole picture of has a
PNG file of the game's own (`picture = { file = "portraits/heatman.png" }`). Its `[dimming]` says which part of a chip's
picture is shown as the chip dims the battle. Its comments explain the fields. It is the app's
alone, so a change to it is a patch version.

## Remixes

`remix.toml` in a game's folder says how the 5DS-style music setting plays its songs: which of Rockman EXE 5 DS's
instruments plays each voice and drum (`[voices]`, `[kit]`), and by song, by its number in the game's song table, which
part plays otherwise, which goes to another instrument where the song's loop starts, and how loud each is.
`crates/nettai-remix` arranges by it (its `recipe.rs` explains the fields). A song it doesn't name plays as the game has
it. It is the app's alone, so a change to it is a patch version.

## Editing in Zed

Install the [Luau extension](https://github.com/4teapo/zed-luau), open the repository root, and generate the
editor's type definitions once:

```sh
python3 .zed/generate-luau-definitions.py
```

The project settings load the generated `.zed/luau-globals.d.luau` (gitignored), use the new type solver, and select
the standard Luau platform. The engine's and the packs' declarations reference each other, so they must be loaded
together; passing each `.d.luau` to the server separately leaves unresolved types. The sources use
`declare extern type`, which current luau-lsp and the content checker both understand. The launch arguments load
only the combined file; `types.definitionFiles` also lists the source declarations so the server treats them as
definitions when they are opened.

After editing a source `.d.luau`, run the Zed task **Luau: regenerate editor definitions** (or the command above),
then **editor: restart language server** from the command palette with a Luau file open. `content/.luaurc` supplies
the pack require aliases.

The editor loads every pack's declarations into one shared environment, so `nettai-content-check` stays the check
for each pack's permitted dependencies. The editor does follow imports, though, and can report cross-module type
errors that the checker (which types `require` as `any`) does not. A module with a same-named folder belongs in that
folder's `init.luau`: luau-lsp resolves the folder before a sibling `.luau` file.

To check every module with import resolution from the command line, regenerate the definitions and run luau-lsp
(on your PATH, or the full path to Zed's downloaded binary):

```sh
luau-lsp analyze --platform=standard --flag:LuauSolverV2=true \
  --definitions=.zed/luau-globals.d.luau --ignore='**/*.d.luau' content
```

## Publishing

The app downloads each game's content from the game's site (`https://nettai.n1gp.net/exe6/` and so on), not from
this repository. To publish a game's content for this engine's version line, once the game's and exelib's
repositories have the commits on main and this checkout's submodules point at them:

Raise the game's version first (below): each release is a version past the last.

```sh
cargo run --release -p nettai-content -- publish exe6 --dry-run   # check and bundle it; show the release
cargo run --release -p nettai-content -- publish exe6             # make the release
```

This needs `gh` signed in with write access to the game's repository. No ROM is read.
The release (`0.31-1.0.0`: the content line, then the game's version) holds the bundle, and the repository's Pages
workflow then puts it on the site. Publishing refuses a dirty or unpushed submodule, content that doesn't type-check,
and a version that isn't past the line's newest. The full procedure is in
[design/content-deployment.md](design/content-deployment.md) §4.

### Versions

A game's `manifest.toml` states its content's version (`version = "1.0.0"`). It is yours to choose, and it alone says
what plays with what: two players play together, and a replay plays, on content of the same major and minor version.

- **Patch** (1.0.0 to 1.0.1): matches play as they did. Text, looks, backgrounds and music; a fix to code no match could
  have run through without stopping.
- **Minor or major** (1.0.0 to 1.1.0): anything else. Any change to how a match plays, however small, and any
  definition, asset name or state field added, removed or renamed: a battle and a replay hold those by number, and one
  more moves the numbers of the rest.

exelib has no version. Each game bundles it, so a change to it is a change to every game that takes it.

Nothing stops a wrong patch version: two players would desync partway through a match (the digests they compare end
it), and old replays would play out otherwise. `publish` says so where a version calls itself compatible with the
line's newest and the code, or the numbering, changed; what to do about it is up to you.

### Changing exelib

Each game's repository locks the exelib commit it goes with (`depends.lock`), and `nettai-content-check` refuses a
game whose lock doesn't match `content/exelib`. To change exelib:

1. Push the change to exelib's main and move `content/exelib` here to it.
2. Check the games against it (`cargo run -p nettai-content-check`).
3. Update each game's lock:

   ```sh
   cargo run -p nettai-content -- lock
   ```

4. Commit and push each game's `depends.lock` in its own repository, then move the game submodules here along with
   exelib's.
