// Equal states can arise from different inputs once their press and release
// edges have passed. A cache lives for one primary pass at one decision.
use crate::observe::AttackHistory;
use nettai_battle::Battle;
use nettai_battle::hud::{Banner, ChipHud, TelopChip, UsedChip};
use nettai_battle::input::Keys;
use nettai_battle::object::{ObjectFlags, Sight};
use std::hash::{Hash, Hasher};

// Compare the entire stream the engine supplies for its rollback digest.
// A match on the 64-bit digest alone would allow collisions.
#[derive(Default, PartialEq)]
struct State(Vec<u8>);
impl Hasher for State {
    fn finish(&self) -> u64 {
        unreachable!("the input stream is compared directly")
    }
    #[inline]
    fn write(&mut self, b: &[u8]) {
        self.0.extend_from_slice(&b.len().to_ne_bytes());
        self.0.extend_from_slice(b);
    }
    #[inline]
    fn write_u8(&mut self, x: u8) {
        self.0.push(x);
    }
    #[inline]
    fn write_u16(&mut self, x: u16) {
        self.0.extend_from_slice(&x.to_ne_bytes());
    }
    #[inline]
    fn write_u32(&mut self, x: u32) {
        self.0.extend_from_slice(&x.to_ne_bytes());
    }
    #[inline]
    fn write_u64(&mut self, x: u64) {
        self.0.extend_from_slice(&x.to_ne_bytes());
    }
    #[inline]
    fn write_usize(&mut self, x: usize) {
        self.0.extend_from_slice(&x.to_ne_bytes());
    }
}
#[derive(PartialEq)]
struct Key {
    after: Keys,
    log: AttackHistory,
    banners: [Banner; 2],
    chips: [Option<UsedChip>; 2],
    chip_hud: [ChipHud; 2],
    // Object visibility and chip displays are presentation fields left out of Battle::hash.
    view: Vec<(bool, Sight, Option<TelopChip>)>,
    state: State,
}
/// Lightweight pure-engine metrics extracted from a fight rollout leaf so cached
/// continuations return identical sensor values to uncached rollouts.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct RolloutMetrics {
    pub own_dmg: f32,
    pub opp_dmg: f32,
    pub own_heal: f32,
    pub opp_bar_dmg: f32,
    pub own_bar_gain: f32,
    pub leaf_lt_v: f32,
    pub leaf_se_cf: f32,
    pub own_busy_frac: f32,
    pub own_immob: f32,
    pub opp_immob: f32,
}

#[derive(Default)]
pub(super) struct Continuations {
    entries: Vec<(Key, f32, RolloutMetrics)>,
    pending: Option<Key>,
    spare: State,
}
impl Continuations {
    // Each hit returns the cached value and rollout metrics. A caller that needs the actual leaf must simulate it.
    pub(super) fn probe(&mut self, b: &Battle, after: Keys, log: AttackHistory) -> Option<(f32, RolloutMetrics)> {
        debug_assert!(self.pending.is_none());
        self.spare.0.clear();
        self.spare.0.reserve(16384);
        b.hash(&mut self.spare);
        let key = Key {
            after,
            log,
            banners: [b.banner, b.remote_telop],
            chips: b.used_chips,
            chip_hud: b.chip_hud,
            view: b
                .objects
                .in_order()
                .map(|r| {
                    let obj = b.objects.get(r);
                    (obj.flags.contains(ObjectFlags::VISIBLE), obj.sight, obj.telop_chip)
                })
                .collect(),
            state: std::mem::take(&mut self.spare),
        };
        if let Some((_, v, m)) = self.entries.iter().find(|(k, _, _)| *k == key) {
            self.spare = key.state;
            return Some((*v, *m));
        }
        self.pending = Some(key);
        None
    }
    pub(super) fn save(&mut self, v: f32, metrics: RolloutMetrics) {
        if let Some(key) = self.pending.take() {
            self.entries.push((key, v, metrics));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved(b: &Battle) -> Continuations {
        let mut cache = Continuations::default();
        assert_eq!(cache.probe(b, Keys::empty(), AttackHistory::default()), None);
        cache.save(0.25, RolloutMetrics::default());
        cache
    }

    #[test]
    fn reuse_requires_the_same_simulation_and_observation() {
        let content = nettai_match::testing::exe6_content();
        let m = nettai_match::pick::live(&content, "exe6", 641201, None).unwrap();
        let mut b = nettai_match::Set::of(&content, &m, 641201).start();
        for _ in 0..1200 {
            if b.player(0).is_some() && b.objects.in_order().next().is_some() {
                break;
            }
            assert!(crate::sim::step_battle(&mut b, [Keys::empty(); 2]));
        }
        let log = AttackHistory::default();
        let mut cache = saved(&b);
        assert_eq!(cache.probe(&b.clone(), Keys::empty(), log), Some((0.25, RolloutMetrics::default())));
        assert_eq!(cache.probe(&b, Keys::B, log), None);
        cache.save(0.5, RolloutMetrics::default());
        assert_eq!(cache.probe(&b, Keys::B, log), Some((0.5, RolloutMetrics::default())));
        assert_eq!(cache.probe(&b, Keys::empty(), log), Some((0.25, RolloutMetrics::default())));
        let mut other = b.clone();
        other.inputs[0].held.toggle(Keys::UP);
        assert_ne!(b.digest(), other.digest());
        assert_eq!(saved(&b).probe(&other, Keys::empty(), log), None);
        let mut recent = log;
        recent.ticks[0][0] ^= 1;
        assert_eq!(saved(&b).probe(&b, Keys::empty(), recent), None);

        let mut other = b.clone();
        other.chip_hud[0].opponent ^= true;
        assert_eq!(b.digest(), other.digest());
        assert_eq!(saved(&b).probe(&other, Keys::empty(), log), None);
        let mut other = b.clone();
        let r = other.objects.in_order().next().unwrap();
        other.objects.get_mut(r).flags.toggle(ObjectFlags::VISIBLE);
        assert_eq!(b.digest(), other.digest());
        assert_eq!(saved(&b).probe(&other, Keys::empty(), log), None);
        let mut other = b.clone();
        other.objects.get_mut(r).sight = match b.objects.get(r).sight {
            Sight::Shared => Sight::ByViewer([true, false]),
            _ => Sight::Shared,
        };
        assert_eq!(b.digest(), other.digest());
        assert_eq!(saved(&b).probe(&other, Keys::empty(), log), None);
        assert_eq!(Continuations::default().probe(&b, Keys::empty(), log), None);
    }
}
