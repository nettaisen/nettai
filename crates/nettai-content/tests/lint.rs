//! `nettai-content check`'s report on definitions, on the engine's test pack
//! and on EXE6's content.

use nettai_battle::content::{Scripts, testing};
use nettai_content::report::{Level, Report};

/// The test content's module `path`'s name.
fn module(path: &str) -> String {
    Scripts::name(testing::ROOT, path)
}

#[test]
fn unfilled_roles_and_single_owner_kinds_are_reported() {
    let mut c = testing::with_test_pack();
    // A kind under objects/ that only one chip folder uses.
    c.scripts.modules.insert(
        module("objects/held/held"),
        "return { kind = new.kind { id = 'held', pool = Pool.effect, update = function(me) end } }".into(),
    );
    c.scripts.modules.insert(
        module("chips/holder/chip"),
        "local held = require('../../objects/held/held')\n\
         return new.record(schema.record_type('holder'), { kind = held.kind })"
            .into(),
    );
    // A role that names a definition, left out.
    let roles = c.scripts.module_mut(testing::ROOT, "test/rules/roles").expect("the test pack's roles");
    assert!(roles.contains("    sparks = defined.sparks,\n"));
    *roles = roles.replace("    sparks = defined.sparks,\n", "    sparks = { plain = defined.sparks.plain },\n");
    // (The test game's index loads every module of it: written again with the new ones.)
    testing::add_index(&mut c.scripts, testing::ROOT);
    c.define().unwrap();
    let mut r = Report::default();
    nettai_content::lint::definitions(&c, &mut r);
    let warnings: Vec<String> =
        r.issues.iter().filter(|i| i.level == Level::Warning).map(|i| format!("{}: {}", i.file, i.message)).collect();
    assert!(warnings.iter().any(|w| w.contains("actions.body_guard_counter is not filled")), "{warnings:?}");
    assert!(!warnings.iter().any(|w| w.contains("anti_damage_counter")), "the test pack fills it: {warnings:?}");
    assert!(warnings.iter().any(|w| w.contains("sparks.guard is not filled")), "{warnings:?}");
    assert!(!warnings.iter().any(|w| w.contains("sparks.plain") || w.contains("effects.") || w.contains("collision.")), "{warnings:?}");
    assert!(warnings.iter().any(|w| w.starts_with("test:objects/held/held.luau: only test:chips/holder uses")), "{warnings:?}");
}

/// The repository's content directory.
const CONTENT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../content");

/// content/'s games `games` (their packs: a load reads each module as it
/// requires it), with their strings: not defined.
fn read(games: &[&str]) -> nettai_battle::Content {
    let mut r = Report::default();
    let games: Vec<String> = games.iter().map(|g| g.to_string()).collect();
    let read = nettai_content::index::read(std::path::Path::new(CONTENT), &games, &mut r).unwrap_or_else(|| panic!("{r}"));
    let mut c = nettai_battle::Content::default();
    c.scripts = read.scripts();
    // (Its game's backgrounds and music, as the loader reads them.)
    if let [game] = &games[..] {
        c.presentation = nettai_content::presentation::read(&read.dir.join(game), game).unwrap_or_else(|e| panic!("{e}"));
    }
    c.strings = read.strings;
    c
}

/// EXE6's content defines without an error in its definitions (each
/// collision type once).
#[test]
fn exe6_content_has_no_definition_errors() {
    let mut c = read(&["exe6"]);
    c.define().unwrap_or_else(|e| panic!("content/exe6: {e}"));
    let mut r = Report::default();
    nettai_content::lint::definitions(&c, &mut r);
    let errors: Vec<String> =
        r.issues.iter().filter(|i| i.level == Level::Error).map(|i| format!("{}: {}", i.file, i.message)).collect();
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

/// The strings tables (content/<game>/locales) name only definitions the content
/// has, and every chip, navi and form of EXE6 has its name in the own
/// language's; so do the library orders (content/<game>/library.toml). The
/// loader reads them apart from the modules; the own language's strings shape
/// the records (a description's lines), which only the custom screen's
/// drawing reads, so the hash leaves the text and its shape out.
#[test]
fn the_strings_name_the_contents_definitions_and_are_not_hashed() {
    let dir = std::path::Path::new(CONTENT);
    let langs = nettai_content::locale::languages(dir);
    assert!(langs.contains(&"en".to_string()) && langs.contains(&"ja".to_string()), "{langs:?}");
    let base = read(&["exe6"]);
    assert!(base.scripts.modules.keys().all(|m| !m.contains("locales/")), "a strings table read as a module");
    let define = |strings: nettai_content::locale::Strings| {
        let mut c = base.clone();
        c.strings = strings;
        c.define().unwrap_or_else(|e| panic!("content/: {e}"));
        c
    };
    // (No pack: the own language names every background the content
    // names.)
    let c = define(base.strings.clone());
    let mut r = Report::default();
    nettai_content::locale::check_games(dir, &c, None, &mut r);
    let mut five = read(&["exe5"]);
    five.define().unwrap_or_else(|e| panic!("content/exe5: {e}"));
    nettai_content::locale::check_games(dir, &five, None, &mut r);
    // The library orders (content/<game>/library.toml) name the games' own
    // definitions, each once, in sections their classes fit.
    nettai_content::library::check_games(dir, &c, &mut r);
    nettai_content::library::check_games(dir, &five, &mut r);
    // Their own chip art is of chips they have.
    nettai_content::chip_art::check_games(dir, &c, &mut r);
    nettai_content::chip_art::check_games(dir, &five, &mut r);
    nettai_content::portraits::check_games(dir, &c, &mut r);
    nettai_content::portraits::check_games(dir, &five, &mut r);
    nettai_content::remix::check_games(dir, &c, &mut r);
    nettai_content::remix::check_games(dir, &five, &mut r);
    let listed = |game, form: &str, lang: &str| nettai_content::portraits::of(dir, game).unwrap().forms[form].name.get(lang).cloned();
    assert_eq!(listed("exe6", "tomahawk_cross", "en").as_deref(), Some("Tomahawk"));
    assert_eq!(listed("exe5", "tomahawk_soul", "ja").as_deref(), Some("トマホーク"));
    assert_eq!(listed("exe6", "gregar_beast", "en"), None);
    for game in ["exe5", "exe6"] {
        assert!(nettai_content::library::load(&dir.join(game)).unwrap().is_some(), "content/{game} has no library.toml");
    }
    // What the check refuses: a chip of another class, a key twice, a key
    // nothing has.
    use nettai_content::library::{Library, Section};
    let wrong = Library {
        chips: vec![(Section::Mega, vec!["cannon".into(), "roll".into(), "roll".into(), "nosuch".into()])],
        collections: [("navicust_programs".to_string(), vec!["nosuch".to_string()]), ("navicust".to_string(), Vec::new())].into(),
    };
    assert_eq!(
        nettai_content::library::check(&wrong, &c.defs),
        [
            "chips.mega: cannon is a Standard chip",
            "chips.mega: roll is in chips.mega already",
            "chips.mega: no chip has the key nosuch",
            "navicust: the game's root holds no such collection (its are chips and navicust_programs, patch_cards)",
            "navicust_programs: nothing has the key nosuch",
        ]
    );
    let errors: Vec<String> = r.issues.iter().filter(|i| i.level == Level::Error).map(|i| format!("{}: {}", i.file, i.message)).collect();
    assert!(errors.is_empty(), "{}", errors.join("\n"));
    // The own strings' shape is in the records: MagPanel's one line.
    let magpanl = c.defs.chip_by_key("magnet_panel").expect("magnet_panel");
    assert_eq!(*c.chip(magpanl).description_lines, 1);
    // Every chip has its whole name in the own language.
    assert_eq!(c.strings.chip("high_cannon").and_then(|s| s.long_name.as_deref()), Some("High Cannon"));
    let mut short = c.strings.clone();
    short.chips.get_mut("cannon").unwrap().long_name = None;
    assert_eq!(
        nettai_content::locale::check(&short, &c.defs, &nettai_content::locale::text_tables([&short], &c.defs), true),
        ["chips.cannon: the content's own language gives every chip its whole name (long_name)"]
    );
    // Other text of the same shape: the same content.
    let mut renamed = base.strings.clone();
    for s in renamed.chips.values_mut() {
        s.name = Some("Renamed".into());
        s.long_name = Some("Renamed".into());
    }
    assert_eq!(define(renamed).hash(), c.hash());
    // Another shape: other records, the same content.
    let mut reshaped = base.strings.clone();
    reshaped.chips.get_mut("magnet_panel").unwrap().description = Some("one\ntwo".into());
    let reshaped = define(reshaped);
    assert_eq!(*reshaped.chip(magpanl).description_lines, 2);
    assert_eq!(reshaped.hash(), c.hash());
}

/// docs/design/content-model-v2.md §4.0: content is one game, its ids
/// local: EXE5's content has `cannon`, EXE5's own, and a name written with a
/// game (`exe6:cannon`, `exe5:cannon`) names nothing. Two games are two
/// contents.
#[test]
fn a_game_loads_alone_under_its_names() {
    let mut c = read(&["exe5"]);
    c.define().unwrap_or_else(|e| panic!("{e}"));
    let d = &c.defs;
    assert_eq!((c.game(), d.game.as_str()), ("exe5", "exe5"));
    assert!(d.chip_by_key("cannon").is_some(), "an id is local to its game");
    assert_eq!(d.chip_by_key("exe6:cannon"), None, "EXE6's chips are another content's"); // (written in full)
    assert_eq!(d.chip_by_key("exe5:cannon"), None, "an id is written without its game"); // (written in full)
    assert!(d.rules().is_some(), "EXE5's rules");
    assert_eq!(c.strings.chip("cannon").and_then(|s| s.name.as_deref()), Some("Cannon"));
    let mut both = read(&["exe6", "exe5"]);
    let e = both.define().unwrap_err().message;
    assert!(e.contains("content holds one game"), "{e}");
}

/// docs/design/content-model-v2.md §4.0: the order of a game's inits'
/// requires is the order its modules load in, and nothing more. Each
/// game's root fields and each section init's modules turned round (the
/// lines that require, from the last to the first) define the same
/// definitions under the same keys, in the same places: no handle moves.
#[test]
fn the_order_of_a_games_requires_moves_no_key_and_no_handle() {
    use nettai_content_api::packs;
    for game in ["exe6", "exe5"] {
        let mut c = read(&[game]);
        let mut turned = c.clone();
        c.define().unwrap_or_else(|e| panic!("content/{game}: {e}"));
        // The game's top module and its section inits among what the load
        // read. Turned round, they stand in for the game's own.
        let top = packs::top_module(game);
        assert!(packs::requires(&c.scripts.modules[&top]).contains(&"@self/rules".to_string()), "{game}/init.luau");
        let inits: Vec<&String> =
            c.scripts.modules.iter().filter(|(m, s)| m.starts_with(game) && (**m == top || s.contains("return merge {"))).map(|(m, _)| m).collect();
        assert!(inits.len() >= 5, "{game}'s inits: {inits:?}");
        let mut count = 0;
        for init in inits {
            let mut lines: Vec<&str> = c.scripts.modules[init].lines().collect();
            // (A root field's `name = require(...)`, a section's `require(...)`.)
            let requires = |l: &str| l.starts_with("    ") && (l.contains("= require(") || l.trim_start().starts_with("require("));
            let at: Vec<usize> = (0..lines.len()).filter(|&i| requires(lines[i])).collect();
            count += at.len();
            let rows: Vec<&str> = at.iter().rev().map(|&i| lines[i]).collect();
            for (&i, row) in at.iter().zip(rows) {
                lines[i] = row;
            }
            turned.scripts.modules.insert(init.clone(), lines.join("\n") + "\n");
        }
        assert!(count > 300, "{game}'s inits: {count} requires");
        turned.define().unwrap_or_else(|e| panic!("content/{game}, turned round: {e}"));
        assert!(c.defs.definitions.defs.len() > 2000, "{game}: {} definitions", c.defs.definitions.defs.len());
        assert_eq!(c.defs.definitions, turned.defs.definitions, "{game}");
        assert_eq!(c.scripts.modules.keys().collect::<Vec<_>>(), turned.scripts.modules.keys().collect::<Vec<_>>(), "{game}: the same modules read");
        assert_eq!(c.defs.chips.len(), turned.defs.chips.len());
        for key in ["cannon", "mini_bomb"] {
            assert_eq!(c.defs.chip_by_key(key), turned.defs.chip_by_key(key), "{game}: {key}'s handle");
        }
        assert_ne!(c.hash(), turned.hash(), "the hash covers the modules' code, an init.luau's too");
    }
}

/// docs/design/content-model-v2.md §4.0: a section's init merges a list
/// of its modules' tables; an id two of them give is an error naming it,
/// at the init.
#[test]
fn an_id_two_modules_give_is_an_error() {
    let mut first = read(&["exe6"]);
    first.define().unwrap_or_else(|e| panic!("content/exe6: {e}"));
    let init = "exe6:chips/init".to_string();
    let once = "    require(\"@self/air_shot\"),\n";
    let doubled = first.scripts.modules[&init].replacen(once, &once.repeat(2), 1);
    assert_ne!(doubled, first.scripts.modules[&init]);
    let mut c = read(&["exe6"]);
    c.scripts.modules.insert(init, doubled);
    let e = c.define().expect_err("an id given twice");
    assert!(e.message.contains("chips/init.luau") && e.message.contains("two modules give air_shot"), "{}", e.message);
}

/// docs/design/content-model-v2.md §4.0: what loads is what the games'
/// top modules (their init.luau) require, in turn, each module read as its
/// require is reached. Each game reads none of the other's, and both read
/// the support pack's modules their requires reach, no other.
#[test]
fn a_load_reads_what_its_games_inits_reach() {
    let (mut six, mut five) = (read(&["exe6"]), read(&["exe5"]));
    assert!(six.scripts.modules.is_empty() && five.scripts.modules.is_empty(), "nothing is read before the load");
    six.define().unwrap_or_else(|e| panic!("content/exe6: {e}"));
    five.define().unwrap_or_else(|e| panic!("content/exe5: {e}"));
    assert!(six.scripts.modules.keys().all(|m| !m.starts_with("exe5")), "EXE6 reads none of EXE5's");
    assert!(five.scripts.modules.keys().all(|m| !m.starts_with("exe6")), "EXE5 reads none of EXE6's");
    for c in [&six, &five] {
        assert!(c.scripts.modules.contains_key(&nettai_content_api::packs::top_module(c.game())), "its top module");
        assert!(c.scripts.modules.keys().any(|m| m.starts_with("exelib:")), "the support pack's modules its modules require");
        assert_eq!(c.scripts.packs[0].id, "exelib", "the support pack first");
    }
}

/// docs/design/rules-in-luau.md R2: EXE5's rules and rule sections
/// (content/exe5/rules) are its game's, beside EXE6's: its pools (16 actors),
/// its banners, its element tables. With them, the EXE5 chips the port has
/// given uses (docs/design/exe5-map.md §15.6); one without a use yet isn't
/// required by its init.luau.
#[test]
fn exe5s_rules_are_its_games() {
    let mut c = read(&["exe5"]);
    c.define().unwrap_or_else(|e| panic!("{e}"));
    let mut exe6 = read(&["exe6"]);
    exe6.define().unwrap_or_else(|e| panic!("{e}"));
    let d = &c.defs;
    assert!(d.rules().is_some(), "EXE5's rules");
    let (six, five) = (exe6.rules(), c.rules());
    assert_eq!(five.pools.slots(), [16, 32, 32]);
    assert_eq!(six.pools.slots(), [32, 32, 32]);
    // EXE5's tables where they are EXE6's, and where they aren't.
    assert_eq!(five.element_weakness, six.element_weakness);
    assert_eq!(five.sine, six.sine);
    assert_eq!(five.holding_banners.len(), 3);
    assert_eq!((five.hp_drain, five.custom_drain), (six.hp_drain, six.custom_drain));
    // The ported chips: EXE5's own, apart from EXE6's of the same key.
    for key in ["cannon", "mini_bomb", "energy_bomb", "panel_grab", "anti_sword", "holy_panel", "full_custom"] {
        assert!(d.chip_by_key(&format!("{key}")).is_some(), "{key}");
    }
    // docs/design/exe5-map.md §15.3 items 10 and 11: EXE5's chips leave
    // their action on the use frame, and AntiNavi's sparkle sits on the
    // panel's center.
    assert!(five.chip_use.leave_on_use && !six.chip_use.leave_on_use);
    assert_eq!((five.chip_use.anti_navi_sparkle.dy, five.chip_use.anti_navi_sparkle.z), (0, 16));
    assert_eq!((six.chip_use.anti_navi_sparkle.dy, six.chip_use.anti_navi_sparkle.z), (16, 32));
    // Item 9: no EXE5 module that uses exelib's makers names an EXE5 collision
    // type that tests EXE6's 0x80 self bit (EXE5's own row 0x3D, `probe`,
    // does).
    assert_eq!(nettai_content::lint::self_bit_targets(&c), vec![]);
    let text = "local slash = require(\"@exelib/swords/slash\")\nlocal collision = require(\"../../rules/collision\")\n\
                return slash.chip { hits = collision.probe }";
    c.scripts.modules.insert("exe5:chips/probing/chip".into(), text.into());
    let found = nettai_content::lint::self_bit_targets(&c);
    assert_eq!(found, vec![("probe".to_string(), "exe5:chips/probing/chip".to_string(), "exelib".to_string())]);
}

/// Each game's types.d.luau declares its value tables' members as the game
/// has them, and exelib's are among every game's.
#[test]
fn the_games_declare_the_names_they_define() {
    let dir = nettai_content::index::content();
    for game in ["exe4", "exe5", "exe6"] {
        let (c, _) = nettai_content::load::load_battle(&dir, game).unwrap_or_else(|e| panic!("{game}: {e}"));
        let mut r = Report::default();
        nettai_content::lint::names(&dir, &c, &mut r);
        let errors: Vec<_> = r.issues.iter().filter(|i| i.level == Level::Error).map(|i| format!("{}: {}", i.file, i.message)).collect();
        assert!(errors.is_empty(), "{game}: {errors:#?}");
    }
}

/// A declaration's members, read as the content check reads them.
#[test]
fn declared_names_are_read_from_a_definitions_file() {
    let d = nettai_content::lint::declared_names("declare Family: {\n    fire: Family, [\"break\"]: Family,\n}\ndeclare Version: {}\n");
    assert_eq!(d, vec![(nettai_content_api::NameKind::Family, vec!["fire".to_string(), "break".to_string()]), (nettai_content_api::NameKind::Version, vec![])]);
}
