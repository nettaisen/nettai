//! Agnostic raw Luau C-API fast-paths for userdata field access and state dispatch.
//!
//! `mlua`'s generated `UserData` `__index`/`__newindex` metamethods run a Lua
//! wrapper function that hashes the field name in a Lua table, invokes a per-field
//! Rust closure through `mlua`'s trampoline, and borrows/clones `AnyUserData`
//! registry references (~160–360 ns per access).
//!
//! This module is completely agnostic to game/engine field names:
//! 1. Callers register any userdata type's fields through [`FieldSink`], which
//!    simultaneously populates `mlua`'s fallback metamethods and builds a
//!    type-erased [`FastTable`] backed by a shared [`AtomPool`].
//! 2. Luau's `useratom` callback assigns each registered string its `i16` atom at
//!    intern time so runtime `__index`/`__newindex` dispatch is a direct O(1)
//!    array lookup with zero string hashing or comparison.
//! 3. Any non-fast case (methods, complex values, uncached handles, validation
//!    errors, read-only writes, unknown fields) falls through cleanly to `mlua`'s
//!    original `__index`/`__newindex` stored in upvalue 1, preserving 100%
//!    bit-for-bit identical behavior and error messages.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::OnceLock;

use mlua::{Lua, UserData, ffi};
use nettai_content_api::{ChoiceKind, CoreApi, FieldType, Fields, Schema, StateId, Value};

use crate::Bound;
use crate::bind::{EXACT, Handle, Handles, Shown, StateOf, field_named, push_handle_cache_table, push_vec3, raw_ctx, read_vec3};

// ---- Direct-mapped per-VM State schema field cache ------------------------------------------

const STATE_CACHE_LEN: usize = 1024;
const STATE_CACHE_MASK: usize = STATE_CACHE_LEN - 1;

/// Direct-mapped cache from `(StateId, interned_str_ptr)` -> `field_idx` inside a VM's [`Bound`].
/// Every hit is verified against `schema.field(i).name.as_bytes() == bytes`, making stale hits
/// across GC pointer reuse impossible while eliminating linear scans over schema fields.
pub(crate) struct StateFieldCache {
    slots: RefCell<Box<[(u32, usize, u16); STATE_CACHE_LEN]>>,
}

impl Default for StateFieldCache {
    fn default() -> Self {
        Self { slots: RefCell::new(Box::new([(0, 0, 0); STATE_CACHE_LEN])) }
    }
}

impl StateFieldCache {
    #[inline]
    pub(crate) fn lookup(&self, id: StateId, schema: &Schema, str_ptr: usize, bytes: &[u8]) -> Option<usize> {
        let key_id = (id.0 as u32) + 1;
        let slot = (((id.0 as usize).wrapping_mul(31)) ^ (str_ptr >> 4)) & STATE_CACHE_MASK;
        {
            let slots = self.slots.borrow();
            let (sid, ptr, fi) = slots[slot];
            if sid == key_id && ptr == str_ptr {
                let idx = fi as usize;
                if idx < schema.fields().len() && schema.field(idx).name.as_bytes() == bytes {
                    return Some(idx);
                }
            }
        }
        let idx = field_named(schema, bytes)?;
        if idx <= u16::MAX as usize {
            self.slots.borrow_mut()[slot] = (key_id, str_ptr, idx as u16);
        }
        Some(idx)
    }
}

// ---- Agnostic atom pool ---------------------------------------------------------------------

/// Dynamic string -> `i16` atom pool populated from registered userdata fields.
#[derive(Default)]
pub(crate) struct AtomPool {
    by_name: HashMap<&'static [u8], i16>,
    max_len: usize,
}

impl AtomPool {
    pub(crate) fn intern(&mut self, name: &'static str) -> usize {
        let bytes = name.as_bytes();
        if let Some(&id) = self.by_name.get(bytes) {
            return id as usize;
        }
        let id = i16::try_from(self.by_name.len()).expect("atom pool fits in i16");
        self.by_name.insert(bytes, id);
        if bytes.len() > self.max_len {
            self.max_len = bytes.len();
        }
        id as usize
    }

    #[inline]
    fn get(&self, bytes: &[u8]) -> i16 {
        if bytes.is_empty() || bytes.len() > self.max_len {
            return -1;
        }
        self.by_name.get(bytes).copied().unwrap_or(-1)
    }
}

static GLOBAL_ATOMS: OnceLock<&'static AtomPool> = OnceLock::new();

/// Install Luau's `useratom` callback backed by `pool` on a fresh VM before modules load.
pub(crate) fn install_useratom(lua: &Lua, pool: &'static AtomPool) {
    let _ = GLOBAL_ATOMS.set(pool);
    unsafe extern "C-unwind" fn useratom(_state: *mut ffi::lua_State, s: *const c_char, len: usize) -> i16 {
        if s.is_null() || len == 0 {
            return -1;
        }
        let Some(&pool) = GLOBAL_ATOMS.get() else { return -1 };
        // SAFETY: Luau passes a valid byte slice `(s, len)` for the string being interned.
        let bytes = unsafe { std::slice::from_raw_parts(s as *const u8, len) };
        pool.get(bytes)
    }
    unsafe {
        let cb = ffi::lua_callbacks(lua.state());
        (*cb).useratom = Some(useratom);
    }
}

// ---- Single-source-of-truth field sink & generic fast table ---------------------------------

type ShownGetter<H> = Box<dyn Fn(&mut dyn CoreApi, H) -> mlua::Result<Value> + Send + Sync>;
type ShownSetter<H> = Box<dyn Fn(&mut dyn CoreApi, H, Value) -> mlua::Result<()> + Send + Sync>;
type BoolGetter<H> = Box<dyn Fn(&mut dyn CoreApi, H) -> mlua::Result<bool> + Send + Sync>;
type BoolSetter<H> = Box<dyn Fn(&mut dyn CoreApi, H, bool) -> mlua::Result<()> + Send + Sync>;
type U16Getter<H> = Box<dyn Fn(&mut dyn CoreApi, H) -> mlua::Result<u16> + Send + Sync>;
type U16Setter<H> = Box<dyn Fn(&mut dyn CoreApi, H, u16) -> mlua::Result<()> + Send + Sync>;
type I64Getter<H> = Box<dyn Fn(&mut dyn CoreApi, H) -> mlua::Result<i64> + Send + Sync>;
type ChoiceGetter<H> = Box<dyn Fn(&mut dyn CoreApi, H) -> u8 + Send + Sync>;
type HandleGetter<H> = Box<dyn Fn(H) -> Handle + Send + Sync>;

/// Single source of truth for declaring a userdata type's fields.
/// Implemented both for `mlua`'s `UserDataFields` (full fallback/errors) and [`FastSink`]
/// (zero-alloc C-API atom dispatch).
pub(crate) trait FieldSink<H: Copy + 'static> {
    fn shown_get(
        &mut self,
        name: &'static str,
        ty: &'static FieldType,
        shown: Shown,
        get: impl Fn(&mut dyn CoreApi, H) -> mlua::Result<Value> + Send + Sync + 'static,
    );

    fn shown_set(
        &mut self,
        name: &'static str,
        ty: &'static FieldType,
        shown: Shown,
        set: impl Fn(&mut dyn CoreApi, H, Value) -> mlua::Result<()> + Send + Sync + 'static,
    );

    fn bool_get(
        &mut self,
        name: &'static str,
        get: impl Fn(&mut dyn CoreApi, H) -> mlua::Result<bool> + Send + Sync + 'static,
    );

    fn bool_set(
        &mut self,
        name: &'static str,
        set: impl Fn(&mut dyn CoreApi, H, bool) -> mlua::Result<()> + Send + Sync + 'static,
    );

    fn u16_get(
        &mut self,
        name: &'static str,
        get: impl Fn(&mut dyn CoreApi, H) -> mlua::Result<u16> + Send + Sync + 'static,
    );

    fn u16_set(
        &mut self,
        name: &'static str,
        what: &'static str,
        set: impl Fn(&mut dyn CoreApi, H, u16) -> mlua::Result<()> + Send + Sync + 'static,
    );

    fn i64_get(
        &mut self,
        name: &'static str,
        get: impl Fn(&mut dyn CoreApi, H) -> mlua::Result<i64> + Send + Sync + 'static,
    );

    fn choice_get(
        &mut self,
        name: &'static str,
        kind: ChoiceKind,
        get: impl Fn(&mut dyn CoreApi, H) -> u8 + Send + Sync + 'static,
    );

    fn handle_get(
        &mut self,
        name: &'static str,
        get: impl Fn(H) -> Handle + Send + Sync + 'static,
    );
}

enum FastGet<H> {
    Shown { ty: &'static FieldType, shown: Shown, get: ShownGetter<H> },
    Bool(BoolGetter<H>),
    U16(U16Getter<H>),
    I64(I64Getter<H>),
    Choice { kind: ChoiceKind, get: ChoiceGetter<H> },
    Handle(HandleGetter<H>),
}

enum FastSet<H> {
    Shown { ty: &'static FieldType, shown: Shown, set: ShownSetter<H> },
    Bool(BoolSetter<H>),
    U16(U16Setter<H>),
}

/// Atom-indexed fast dispatch table for a single userdata handle type `H`.
pub(crate) struct FastTable<H: Copy + 'static> {
    getters: Vec<Option<FastGet<H>>>,
    setters: Vec<Option<FastSet<H>>>,
    extract: fn(Handle) -> Option<H>,
    fallback_state: Option<fn(H) -> StateOf>,
}

impl<H: Copy + 'static> FastTable<H> {
    pub(crate) fn new(extract: fn(Handle) -> Option<H>) -> Self {
        Self { getters: Vec::new(), setters: Vec::new(), extract, fallback_state: None }
    }

    pub(crate) fn with_fallback_state(mut self, f: fn(H) -> StateOf) -> Self {
        self.fallback_state = Some(f);
        self
    }

    pub(crate) fn has_setters(&self) -> bool {
        self.fallback_state.is_some() || self.setters.iter().any(Option::is_some)
    }

    fn set_getter(&mut self, atom: usize, g: FastGet<H>) {
        if self.getters.len() <= atom {
            self.getters.resize_with(atom + 1, || None);
        }
        self.getters[atom] = Some(g);
    }

    fn set_setter(&mut self, atom: usize, s: FastSet<H>) {
        if self.setters.len() <= atom {
            self.setters.resize_with(atom + 1, || None);
        }
        self.setters[atom] = Some(s);
    }
}

/// [`FieldSink`] implementation that interns field names into an [`AtomPool`] and
/// populates a [`FastTable<H>`].
pub(crate) struct FastSink<'a, H: Copy + 'static> {
    atoms: &'a mut AtomPool,
    table: &'a mut FastTable<H>,
}

impl<'a, H: Copy + 'static> FastSink<'a, H> {
    pub(crate) fn new(atoms: &'a mut AtomPool, table: &'a mut FastTable<H>) -> Self {
        Self { atoms, table }
    }
}

impl<H: Copy + 'static> FieldSink<H> for FastSink<'_, H> {
    fn shown_get(
        &mut self,
        name: &'static str,
        ty: &'static FieldType,
        shown: Shown,
        get: impl Fn(&mut dyn CoreApi, H) -> mlua::Result<Value> + Send + Sync + 'static,
    ) {
        let atom = self.atoms.intern(name);
        self.table.set_getter(atom, FastGet::Shown { ty, shown, get: Box::new(get) });
    }

    fn shown_set(
        &mut self,
        name: &'static str,
        ty: &'static FieldType,
        shown: Shown,
        set: impl Fn(&mut dyn CoreApi, H, Value) -> mlua::Result<()> + Send + Sync + 'static,
    ) {
        let atom = self.atoms.intern(name);
        self.table.set_setter(atom, FastSet::Shown { ty, shown, set: Box::new(set) });
    }

    fn bool_get(
        &mut self,
        name: &'static str,
        get: impl Fn(&mut dyn CoreApi, H) -> mlua::Result<bool> + Send + Sync + 'static,
    ) {
        let atom = self.atoms.intern(name);
        self.table.set_getter(atom, FastGet::Bool(Box::new(get)));
    }

    fn bool_set(
        &mut self,
        name: &'static str,
        set: impl Fn(&mut dyn CoreApi, H, bool) -> mlua::Result<()> + Send + Sync + 'static,
    ) {
        let atom = self.atoms.intern(name);
        self.table.set_setter(atom, FastSet::Bool(Box::new(set)));
    }

    fn u16_get(
        &mut self,
        name: &'static str,
        get: impl Fn(&mut dyn CoreApi, H) -> mlua::Result<u16> + Send + Sync + 'static,
    ) {
        let atom = self.atoms.intern(name);
        self.table.set_getter(atom, FastGet::U16(Box::new(get)));
    }

    fn u16_set(
        &mut self,
        name: &'static str,
        _what: &'static str,
        set: impl Fn(&mut dyn CoreApi, H, u16) -> mlua::Result<()> + Send + Sync + 'static,
    ) {
        let atom = self.atoms.intern(name);
        self.table.set_setter(atom, FastSet::U16(Box::new(set)));
    }

    fn i64_get(
        &mut self,
        name: &'static str,
        get: impl Fn(&mut dyn CoreApi, H) -> mlua::Result<i64> + Send + Sync + 'static,
    ) {
        let atom = self.atoms.intern(name);
        self.table.set_getter(atom, FastGet::I64(Box::new(get)));
    }

    fn choice_get(
        &mut self,
        name: &'static str,
        kind: ChoiceKind,
        get: impl Fn(&mut dyn CoreApi, H) -> u8 + Send + Sync + 'static,
    ) {
        let atom = self.atoms.intern(name);
        self.table.set_getter(atom, FastGet::Choice { kind, get: Box::new(get) });
    }

    fn handle_get(
        &mut self,
        name: &'static str,
        get: impl Fn(H) -> Handle + Send + Sync + 'static,
    ) {
        let atom = self.atoms.intern(name);
        self.table.set_getter(atom, FastGet::Handle(Box::new(get)));
    }
}

// ---- Low-level C-API helpers ----------------------------------------------------------------

const UPVAL_ORIG: c_int = ffi::lua_upvalueindex(1);
const UPVAL_HANDLES: c_int = ffi::lua_upvalueindex(2);
const UPVAL_CHOICES: c_int = ffi::lua_upvalueindex(3);
const UPVAL_TABLE: c_int = ffi::lua_upvalueindex(4);

#[inline(never)]
unsafe fn fallback_index(state: *mut ffi::lua_State) -> c_int {
    unsafe {
        match ffi::lua_type(state, UPVAL_ORIG) {
            ffi::LUA_TFUNCTION => {
                ffi::lua_pushvalue(state, UPVAL_ORIG);
                ffi::lua_insert(state, 1);
                ffi::lua_call(state, 2, 1);
                1
            }
            ffi::LUA_TTABLE => {
                ffi::lua_pushvalue(state, 2);
                ffi::lua_gettable(state, UPVAL_ORIG);
                1
            }
            _ => {
                ffi::lua_pushnil(state);
                1
            }
        }
    }
}

#[inline(never)]
unsafe fn fallback_newindex(state: *mut ffi::lua_State) -> c_int {
    unsafe {
        match ffi::lua_type(state, UPVAL_ORIG) {
            ffi::LUA_TFUNCTION => {
                ffi::lua_pushvalue(state, UPVAL_ORIG);
                ffi::lua_insert(state, 1);
                ffi::lua_call(state, 3, 0);
                0
            }
            ffi::LUA_TTABLE => {
                ffi::lua_pushvalue(state, 2);
                ffi::lua_pushvalue(state, 3);
                ffi::lua_settable(state, UPVAL_ORIG);
                0
            }
            _ => 0,
        }
    }
}

#[inline(always)]
unsafe fn read_atom(state: *mut ffi::lua_State) -> Option<usize> {
    let mut atom: c_int = -1;
    let ptr = unsafe { ffi::lua_tostringatom(state, 2, &mut atom) };
    if ptr.is_null() || atom < 0 { None } else { Some(atom as usize) }
}

#[inline(always)]
unsafe fn push_cached_handle(state: *mut ffi::lua_State, h: Handle) -> bool {
    let Some(at) = Handles::place(h) else { return false };
    unsafe {
        if ffi::lua_rawgeti(state, UPVAL_HANDLES, (at + 1) as ffi::lua_Integer) != ffi::LUA_TNIL {
            return true;
        }
        ffi::lua_pop(state, 1);
        false
    }
}

#[inline(always)]
unsafe fn push_choice(state: *mut ffi::lua_State, kind: ChoiceKind, index: u8) -> bool {
    let Some(slot) = crate::choice::cache_slot(kind, index) else {
        unsafe { ffi::lua_pushnil(state); }
        return true;
    };
    unsafe {
        if ffi::lua_rawgeti(state, UPVAL_CHOICES, ffi::lua_Integer::from(slot)) != ffi::LUA_TNIL {
            return true;
        }
        ffi::lua_pop(state, 1);
        false
    }
}

#[inline(always)]
unsafe fn push_shown_fast(state: *mut ffi::lua_State, v: Value, ty: &FieldType, shown: Shown) -> bool {
    match v {
        Value::Nil => {
            unsafe { ffi::lua_pushnil(state); }
            true
        }
        Value::Bool(b) => {
            unsafe { ffi::lua_pushboolean(state, c_int::from(b)); }
            true
        }
        Value::Int(i) => match shown {
            Shown::Plain => match ty {
                FieldType::Enum(names) => {
                    if let Some(kind) = crate::choice::kind_of(names) {
                        if (i as usize) < names.len() {
                            unsafe { push_choice(state, kind, i as u8) }
                        } else {
                            unsafe { ffi::lua_pushnil(state); }
                            true
                        }
                    } else {
                        false
                    }
                }
                _ => {
                    unsafe { ffi::lua_pushnumber(state, i as f64); }
                    true
                }
            },
            Shown::Turned => {
                unsafe { ffi::lua_pushboolean(state, c_int::from(i != 0)); }
                true
            }
            Shown::Mood => {
                if i == 0xFF {
                    unsafe { push_choice(state, ChoiceKind::Mood, 0) }
                } else {
                    unsafe { ffi::lua_pushnumber(state, i as f64); }
                    true
                }
            }
            Shown::Holds => {
                if i == 0xFFFF {
                    unsafe { push_choice(state, ChoiceKind::Timer, 0) }
                } else {
                    unsafe { ffi::lua_pushnumber(state, i as f64); }
                    true
                }
            }
            Shown::NoneAt0xFF => {
                if i == 0xFF {
                    unsafe { ffi::lua_pushnil(state); }
                } else {
                    unsafe { ffi::lua_pushnumber(state, i as f64); }
                }
                true
            }
            Shown::Choice(kind) => {
                if (i as usize) < kind.members().len() {
                    unsafe { push_choice(state, kind, i as u8) }
                } else {
                    unsafe { ffi::lua_pushnil(state); }
                    true
                }
            }
            Shown::Element => unsafe { crate::element::push_cached(state, (i as u8) as usize) },
            Shown::Secondary => unsafe { crate::element::push_cached(state, 256 + ((i as u8) & 0xF0) as usize) },
            Shown::Parts => false,
        },
        Value::Object(o) => unsafe { push_cached_handle(state, Handle::Object(o)) },
        Value::Vec3(p) => {
            unsafe { push_vec3(state, p); }
            true
        }
        Value::Def(r, h) => unsafe { crate::push_def_cached(state, r, h) },
        Value::Asset(..) | Value::Code(_) => false,
    }
}

#[inline(always)]
unsafe fn read_exact_int(state: *mut ffi::lua_State, idx: c_int) -> Option<i64> {
    unsafe {
        if ffi::lua_type(state, idx) != ffi::LUA_TNUMBER {
            return None;
        }
        let n = ffi::lua_tonumber(state, idx);
        if n.fract() == 0.0 && n.abs() <= EXACT { Some(n as i64) } else { None }
    }
}

#[inline(always)]
unsafe fn read_shown_fast(
    state: *mut ffi::lua_State,
    idx: c_int,
    bound: &Bound,
    ty: &FieldType,
    shown: Shown,
) -> Option<Value> {
    let t = unsafe { ffi::lua_type(state, idx) };
    match shown {
        Shown::Plain => match t {
            ffi::LUA_TNUMBER => {
                if matches!(ty, FieldType::U8 | FieldType::U16 | FieldType::U32 | FieldType::I8 | FieldType::I16 | FieldType::I32) {
                    unsafe { read_exact_int(state, idx).map(Value::Int) }
                } else {
                    None
                }
            }
            ffi::LUA_TBOOLEAN => {
                if matches!(ty, FieldType::Bool) {
                    Some(Value::Bool(unsafe { ffi::lua_toboolean(state, idx) != 0 }))
                } else {
                    None
                }
            }
            ffi::LUA_TNIL => {
                if matches!(ty, FieldType::Object | FieldType::Ref(..) | FieldType::Asset(..)) {
                    Some(Value::Nil)
                } else {
                    None
                }
            }
            ffi::LUA_TUSERDATA => match ty {
                FieldType::Object => {
                    let p = unsafe { ffi::lua_touserdata(state, idx) as usize };
                    if let Some(Handle::Object(o)) = bound.handles.lookup_ptr(p) {
                        return Some(Value::Object(o));
                    }
                    None
                }
                FieldType::Vec3 => unsafe { read_vec3(state, idx).map(Value::Vec3) },
                _ => None,
            },
            ffi::LUA_TTABLE => {
                if let FieldType::Ref(reg, None) = ty {
                    let p = unsafe { ffi::lua_topointer(state, idx) as usize };
                    if let Some((r, h)) = bound.def_by_ptr(p)
                        && r == *reg
                    {
                        return Some(Value::Def(r, h));
                    }
                }
                None
            }
            _ => None,
        },
        Shown::Turned => {
            if t == ffi::LUA_TBOOLEAN {
                Some(Value::Int(i64::from(unsafe { ffi::lua_toboolean(state, idx) != 0 })))
            } else {
                None
            }
        }
        Shown::Mood => {
            let n = unsafe { read_exact_int(state, idx)? };
            (n != 0xFF).then_some(Value::Int(n))
        }
        Shown::Holds => {
            let n = unsafe { read_exact_int(state, idx)? };
            (n != 0xFFFF).then_some(Value::Int(n))
        }
        Shown::NoneAt0xFF => match t {
            ffi::LUA_TNIL => Some(Value::Int(0xFF)),
            ffi::LUA_TNUMBER => {
                let n = unsafe { read_exact_int(state, idx)? };
                (n != 0xFF).then_some(Value::Int(n))
            }
            _ => None,
        },
        Shown::Element | Shown::Secondary | Shown::Parts | Shown::Choice(_) => None,
    }
}

#[inline(always)]
unsafe fn ctx_and_handle(state: *mut ffi::lua_State) -> Option<(&'static mut dyn CoreApi, &'static Bound, Handle)> {
    let (api, bound) = raw_ctx()?;
    let ptr = unsafe { ffi::lua_touserdata(state, 1) as usize };
    let bound_ref = unsafe { &*bound.as_ptr() };
    let handle = bound_ref.handles.lookup_ptr(ptr)?;
    let api_ref = unsafe { &mut *api.as_ptr() };
    Some((api_ref, bound_ref, handle))
}

// ---- Agnostic State schema read/write helpers -----------------------------------------------

#[inline]
unsafe fn try_state_get(state: *mut ffi::lua_State, api: &mut dyn CoreApi, bound: &Bound, of: StateOf) -> bool {
    if unsafe { ffi::lua_type(state, 2) } != ffi::LUA_TSTRING {
        return false;
    }
    let mut len: usize = 0;
    let ptr = unsafe { ffi::lua_tolstring(state, 2, &mut len) };
    if ptr.is_null() {
        return false;
    }
    let bytes = unsafe { std::slice::from_raw_parts(ptr as *const u8, len) };
    let view;
    let fields: Option<&dyn Fields> = match of {
        StateOf::Object(o) => match api.state_mut(o) {
            Some(v) => { view = v; Some(&view as &dyn Fields) }
            None => None,
        },
        StateOf::Action(o) => match api.action_state_mut(o) {
            Ok(v) => { view = v; Some(&view as &dyn Fields) }
            Err(_) => None,
        },
        StateOf::ActionAs(o, id) => match api.attack_state_for(o, id) {
            Ok(v) => { view = v; Some(&view as &dyn Fields) }
            Err(_) => None,
        },
        StateOf::Rules(c) => api.rules_state_mut(c.side).ok().map(|b| b as &dyn Fields),
        StateOf::Stats(side) => api.navi_game_stats_mut(side).ok().map(|b| b as &dyn Fields),
        StateOf::Setup(c) => api.rules_setup(c.side).ok().map(|b| b as &dyn Fields),
    };
    let Some(s) = fields else { return false };
    let id = s.id();
    let schema = bound.manifest.schema(id);
    let Some(i) = bound.state_fields.lookup(id, schema, ptr as usize, bytes) else { return false };
    let ty = &schema.field(i).ty;
    if !ty.is_scalar() {
        return false;
    }
    unsafe { push_shown_fast(state, s.get(schema, i).load(), ty, Shown::Plain) }
}

#[inline]
unsafe fn try_state_set(state: *mut ffi::lua_State, api: &mut dyn CoreApi, bound: &Bound, of: StateOf) -> bool {
    if unsafe { ffi::lua_type(state, 2) } != ffi::LUA_TSTRING {
        return false;
    }
    let mut len: usize = 0;
    let ptr = unsafe { ffi::lua_tolstring(state, 2, &mut len) };
    if ptr.is_null() {
        return false;
    }
    let bytes = unsafe { std::slice::from_raw_parts(ptr as *const u8, len) };
    let mut view;
    let fields: Option<&mut dyn Fields> = match of {
        StateOf::Object(o) => match api.state_mut(o) {
            Some(v) => { view = v; Some(&mut view as &mut dyn Fields) }
            None => None,
        },
        StateOf::Action(o) => match api.action_state_mut(o) {
            Ok(v) => { view = v; Some(&mut view as &mut dyn Fields) }
            Err(_) => None,
        },
        StateOf::ActionAs(o, id) => match api.attack_state_for(o, id) {
            Ok(v) => { view = v; Some(&mut view as &mut dyn Fields) }
            Err(_) => None,
        },
        StateOf::Rules(c) => api.rules_state_mut(c.side).ok().map(|b| b as &mut dyn Fields),
        StateOf::Stats(side) => api.navi_game_stats_mut(side).ok().map(|b| b as &mut dyn Fields),
        StateOf::Setup(_) => None,
    };
    let Some(s) = fields else { return false };
    let id = s.id();
    let schema = bound.manifest.schema(id);
    let Some(i) = bound.state_fields.lookup(id, schema, ptr as usize, bytes) else { return false };
    let place = schema.place(i);
    let ty = place.ty();
    if !ty.is_scalar() {
        return false;
    }
    let Some(v) = (unsafe { read_shown_fast(state, 3, bound, ty, Shown::Plain) }) else { return false };
    s.set_at(place, v).is_ok()
}

// ---- Generic C-API metamethod trampolines ---------------------------------------------------

unsafe extern "C-unwind" fn generic_index<H: Copy + 'static>(state: *mut ffi::lua_State) -> c_int {
    let table = unsafe { &*(ffi::lua_tolightuserdata(state, UPVAL_TABLE) as *const FastTable<H>) };
    if let Some((api, bound, handle)) = unsafe { ctx_and_handle(state) }
        && let Some(h) = (table.extract)(handle)
    {
        if let Some(atom) = unsafe { read_atom(state) }
            && let Some(Some(getter)) = table.getters.get(atom)
        {
            let ok = match getter {
                FastGet::Shown { ty, shown, get } => get(api, h).ok().is_some_and(|v| unsafe { push_shown_fast(state, v, ty, *shown) }),
                FastGet::Bool(get) => get(api, h).ok().is_some_and(|b| {
                    unsafe { ffi::lua_pushboolean(state, c_int::from(b)); }
                    true
                }),
                FastGet::U16(get) => get(api, h).ok().is_some_and(|n| {
                    unsafe { ffi::lua_pushnumber(state, f64::from(n)); }
                    true
                }),
                FastGet::I64(get) => get(api, h).ok().is_some_and(|n| {
                    unsafe { ffi::lua_pushnumber(state, n as f64); }
                    true
                }),
                FastGet::Choice { kind, get } => unsafe { push_choice(state, *kind, get(api, h)) },
                FastGet::Handle(get) => unsafe { push_cached_handle(state, get(h)) },
            };
            if ok {
                return 1;
            }
        }
        if let Some(to_state) = table.fallback_state
            && unsafe { try_state_get(state, api, bound, to_state(h)) }
        {
            return 1;
        }
    }
    unsafe { fallback_index(state) }
}

unsafe extern "C-unwind" fn generic_newindex<H: Copy + 'static>(state: *mut ffi::lua_State) -> c_int {
    let table = unsafe { &*(ffi::lua_tolightuserdata(state, UPVAL_TABLE) as *const FastTable<H>) };
    if let Some((api, bound, handle)) = unsafe { ctx_and_handle(state) }
        && let Some(h) = (table.extract)(handle)
    {
        if let Some(atom) = unsafe { read_atom(state) }
            && let Some(Some(setter)) = table.setters.get(atom)
        {
            let ok = match setter {
                FastSet::Shown { ty, shown, set } => unsafe { read_shown_fast(state, 3, bound, ty, *shown) }
                    .is_some_and(|v| set(api, h, v).is_ok()),
                FastSet::Bool(set) => {
                    if unsafe { ffi::lua_type(state, 3) } == ffi::LUA_TBOOLEAN {
                        set(api, h, unsafe { ffi::lua_toboolean(state, 3) != 0 }).is_ok()
                    } else {
                        false
                    }
                }
                FastSet::U16(set) => unsafe { read_exact_int(state, 3) }
                    .is_some_and(|n| set(api, h, n as u16).is_ok()),
            };
            if ok {
                return 0;
            }
        }
        if let Some(to_state) = table.fallback_state
            && unsafe { try_state_set(state, api, bound, to_state(h)) }
        {
            return 0;
        }
    }
    unsafe { fallback_newindex(state) }
}

unsafe extern "C-unwind" fn state_index(state: *mut ffi::lua_State) -> c_int {
    if let Some((api, bound, Handle::State(of))) = unsafe { ctx_and_handle(state) }
        && unsafe { try_state_get(state, api, bound, of) }
    {
        return 1;
    }
    unsafe { fallback_index(state) }
}

unsafe extern "C-unwind" fn state_newindex(state: *mut ffi::lua_State) -> c_int {
    if let Some((api, bound, Handle::State(of))) = unsafe { ctx_and_handle(state) }
        && unsafe { try_state_set(state, api, bound, of) }
    {
        return 0;
    }
    unsafe { fallback_newindex(state) }
}

// ---- Generic metatable wrappers -------------------------------------------------------------

fn patch_mt<T: UserData + 'static>(
    lua: &Lua,
    sample: T,
    table_ptr: *const c_void,
    fast_index: Option<ffi::lua_CFunction>,
    fast_newindex: Option<ffi::lua_CFunction>,
) -> mlua::Result<()> {
    let ud = lua.create_userdata(sample)?;
    let nup = if table_ptr.is_null() { 3 } else { 4 };
    lua.exec_raw_lua(|raw| -> mlua::Result<()> {
        unsafe {
            let state = raw.state();
            raw.push(&ud)?;
            if ffi::lua_getmetatable(state, -1) != 0 {
                if let Some(idx_fn) = fast_index {
                    ffi::lua_pushlstring(state, c"__index".as_ptr(), 7);
                    ffi::lua_rawget(state, -2);
                    push_handle_cache_table(state);
                    crate::choice::push_cache_table(state);
                    if !table_ptr.is_null() {
                        ffi::lua_pushlightuserdata(state, table_ptr as *mut c_void);
                    }
                    ffi::lua_pushcclosured(state, idx_fn, CStr::from_bytes_with_nul_unchecked(b"__index\0").as_ptr(), nup);
                    ffi::lua_pushlstring(state, c"__index".as_ptr(), 7);
                    ffi::lua_insert(state, -2);
                    ffi::lua_rawset(state, -3);
                }
                if let Some(nidx_fn) = fast_newindex {
                    ffi::lua_pushlstring(state, c"__newindex".as_ptr(), 10);
                    ffi::lua_rawget(state, -2);
                    push_handle_cache_table(state);
                    crate::choice::push_cache_table(state);
                    if !table_ptr.is_null() {
                        ffi::lua_pushlightuserdata(state, table_ptr as *mut c_void);
                    }
                    ffi::lua_pushcclosured(state, nidx_fn, CStr::from_bytes_with_nul_unchecked(b"__newindex\0").as_ptr(), nup);
                    ffi::lua_pushlstring(state, c"__newindex".as_ptr(), 10);
                    ffi::lua_insert(state, -2);
                    ffi::lua_rawset(state, -3);
                }
                ffi::lua_pop(state, 1);
            }
            ffi::lua_pop(state, 1);
        }
        Ok(())
    })?;
    Ok(())
}

/// Wrap `T`'s metatable with the generic atom-dispatched C-API fast-path backed by `table`.
pub(crate) fn wrap_fast_table<T: UserData + 'static, H: Copy + 'static>(
    lua: &Lua,
    sample: T,
    table: &'static FastTable<H>,
) -> mlua::Result<()> {
    let ptr = table as *const FastTable<H> as *const c_void;
    let newindex = if table.has_setters() { Some(generic_newindex::<H> as ffi::lua_CFunction) } else { None };
    patch_mt(lua, sample, ptr, Some(generic_index::<H>), newindex)
}

/// Wrap the schema-backed `State` userdata metatable with the generic state cache fast-path.
pub(crate) fn wrap_state_metatable<T: UserData + 'static>(lua: &Lua, sample: T) -> mlua::Result<()> {
    patch_mt(lua, sample, std::ptr::null(), Some(state_index), Some(state_newindex))
}
