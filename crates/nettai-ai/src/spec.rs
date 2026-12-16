//! Observation layout for `nettai-ai`:
//! - Automatic 25-dim sandbox behavioral chip fingerprinting (`probe.rs`, cached per `ContentHash`).
//! - Direct `CustomScreenChoice` custom-screen encoding (no cursor navigator or key-probe).
//! - Explicit 2D relative geometry `(dx, dy)` on panels, objects, and general tokens.
//! - Versioned by an FNV-1a 64-bit `spec_hash` checked strictly on weight load.

use crate::names;

macro_rules! features {
    ($(#[$doc:meta])* $set:ident { $($field:ident: $w:expr),* $(,)? }) => {
        $(#[$doc])*
        #[allow(non_upper_case_globals)]
        pub mod $set {
            pub const FIELDS: &[(&str, usize)] = &[$((stringify!($field), $w)),*];
            pub const WIDTH: usize = 0 $(+ $w)*;
            features!(@at 0usize; $($field: $w),*);
        }
    };
    (@at $at:expr; $field:ident: $w:expr $(, $rest:ident: $rw:expr)*) => {
        pub const $field: usize = $at;
        features!(@at $at + $w; $($rest: $rw),*);
    };
    (@at $at:expr;) => {};
}

/// Recent per-tick `Battle::attacked_panels` history length.
pub const LOG_TICKS: usize = 8;

features! {
    /// Global state token (1 token): phase, gauge, turn, HP, charges, own stats,
    /// hand/folder counts, telops, reaction delay, screen state, and spatial summary.
    general {
        phase: 4,
        screen_phase: 4,
        gauge: 2,
        turn: 3,
        battle_time: 1,
        own_hp: 3,
        other_hp: 4,
        own_charge: 7,
        other_charge: 4,
        own_stats: 8,
        chips_left: 3,
        telops: 8,
        used_chip: 2,
        delay: 1,
        screen: 6,
        navis: 3,
        spatial: 13,
        spatial_ext: 5,
        temporal: 12,
        opp_memory: 8,
        own_bugs: 16,
    }
}

features! {
    /// Each of the 18 playable 3×6 panels (mirrored to viewer's perspective),
    /// with explicit relative coordinates to own navi and visible enemy navi.
    panels {
        place: 2,
        rule: 12,
        owner: 3,
        state: 6,
        highlight: 1,
        on_it: 7,
        attacked: 2 * super::LOG_TICKS,
        rel: 7,
    }
}

features! {
    /// Visible field objects (actors, attacks, effects), with explicit relative
    /// coordinates to own navi and visible enemy navi.
    objects {
        pool: 3,
        class: 5,
        side: 3,
        player: 2,
        panel: 4,
        offset: 3,
        velocity: 3,
        facing: 1,
        hp: 4,
        damage: 1,
        element: 10,
        collision: 12,
        region: 18,
        status: 21,
        timers: 9,
        barrier: 3,
        actor: 6,
        action: 11,
        anim: 1,
        rel: 4,
    }
}

features! {
    /// A chip in hand / enemy's last used chip (`chips`), or a custom screen
    /// slot (`slots`). Carries static record facts, PA/damage delta, button
    /// effect, dual-hash name id, and 25-dim automatic sandbox behavioral fingerprint (`probe.rs`).
    chips {
        role: 3,
        hand_place: 1,
        slot: 12,
        facts: 6 + 5 + 27 + 4 + 8 + 3 + 8 + 6 + 5 + 9 + 4 + 3,
        in_hand: 5,
        on_screen: 9 + 2 + 4,
        pointer: 2,
        button_effect: 5,
        would_be: 4,
        used: 4,
        screen_synergy: 8,
        probe: crate::probe::PROBE_WIDTH,
    }
}

features! {
    /// Non-default scalars of the viewer's own navi stats and rules state (pool-only).
    rules {
        source: 2,
        ty: 6,
        value: 4,
        place: 2,
    }
}

features! {
    /// Own form, visible enemy form, and custom-screen form-list / offer entries.
    forms {
        role: 3,
        window: 3,
        facts: 6 + 4 + 5,
        form_synergy: 4,
    }
}

features! {
    /// Publicly observed opponent chips used earlier in this round (card counting).
    opp_used {
        class: 5,
        element: 6,
        stats: 7,
        probe: crate::probe::PROBE_WIDTH,
    }
}

features! {
    /// Distinct undrawn chips remaining in the viewer's own folder (100% public self-knowledge).
    own_folder {
        class: 5,
        element: 6,
        stats: 6,
        probe: crate::probe::PROBE_WIDTH,
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Set {
    pub name: &'static str,
    pub count: usize,
    pub width: usize,
    pub ids: usize,
    pub id_names: &'static [&'static str],
    pub fields: &'static [(&'static str, usize)],
}

pub const GENERAL: usize = 0;
pub const PANELS: usize = 1;
pub const OBJECTS: usize = 2;
pub const CHIPS: usize = 3;
pub const SLOTS: usize = 4;
pub const RULES: usize = 5;
pub const FORMS: usize = 6;
pub const OPP_USED: usize = 7;
pub const OWN_FOLDER: usize = 8;

pub const HAND_TOKENS: usize = 6;
pub const USED_TOKEN: usize = HAND_TOKENS;
pub const SLOT_TOKENS: usize = nettai_battle::custom::screen::SLOTS;
pub const OPP_USED_TOKENS: usize = 8;
pub const OWN_FOLDER_TOKENS: usize = 16;

pub const SETS: [Set; 9] = [
    Set { name: "general", count: 1, width: general::WIDTH, ids: 4, id_names: &["own_navi", "other_navi"], fields: general::FIELDS },
    Set { name: "panels", count: 18, width: panels::WIDTH, ids: 2, id_names: &["type"], fields: panels::FIELDS },
    Set { name: "objects", count: 48, width: objects::WIDTH, ids: 6, id_names: &["kind", "identity", "action"], fields: objects::FIELDS },
    Set { name: "chips", count: HAND_TOKENS + 1, width: chips::WIDTH, ids: 2, id_names: &["chip"], fields: chips::FIELDS },
    Set { name: "slots", count: SLOT_TOKENS, width: chips::WIDTH, ids: 2, id_names: &["chip"], fields: chips::FIELDS },
    Set { name: "rules", count: 96, width: rules::WIDTH, ids: 4, id_names: &["field", "value"], fields: rules::FIELDS },
    Set { name: "forms", count: 12, width: forms::WIDTH, ids: 2, id_names: &["form"], fields: forms::FIELDS },
    Set { name: "opp_used", count: OPP_USED_TOKENS, width: opp_used::WIDTH, ids: 2, id_names: &["chip"], fields: opp_used::FIELDS },
    Set { name: "own_folder", count: OWN_FOLDER_TOKENS, width: own_folder::WIDTH, ids: 2, id_names: &["chip"], fields: own_folder::FIELDS },
];

/// Joint fight actions: 5 directions (none, up, down, toward, away) × A × B.
pub const FIGHT_ACTIONS: usize = 20;
/// Direct custom-screen form list entries.
pub const FORM_ENTRIES: usize = nettai_battle::custom::screen::FORM_LIST_ENTRIES;
/// Direct custom-screen actions: 12 slot pointers + 5 form-list entries.
pub const SCREEN_ACTIONS: usize = SLOT_TOKENS + FORM_ENTRIES;

/// Canonical text description of the observation layout.
pub fn text() -> String {
    let mut out = format!(
        // The original header is part of the observation hash stored in published weights.
        "nettai hybrid observation v1\nnames {} buckets {}\nfight actions {FIGHT_ACTIONS}\nopp actions {FIGHT_ACTIONS}\nscreen actions {SCREEN_ACTIONS} form entries {FORM_ENTRIES}\n",
        names::DESCRIPTION,
        names::BUCKETS,
    );
    out += &format!("chips: hand {HAND_TOKENS} used 1; slots {SLOT_TOKENS}\n");
    for s in SETS {
        out += &format!("set {} count {} width {} ids {} ({})\n", s.name, s.count, s.width, s.ids, s.id_names.join(","));
        for (name, w) in s.fields {
            out += &format!("  {name}: {w}\n");
        }
    }
    out
}

/// FNV-1a 64-bit hash of [`text()`], as 16 lowercase hex digits.
pub fn hash() -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in text().as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}
