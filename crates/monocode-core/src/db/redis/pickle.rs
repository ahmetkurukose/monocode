//! Reading Python pickles without running them. Caches such as
//! Flask-Caching (`!` + pickle) and Django keep pickled objects in Redis;
//! this turns them into JSON so the grid and preview can show them.
//!
//! Nothing is imported or called: a pickle's globals and calls stay data
//! (`{"__class__": "module.Name", "args": […]}`). A few standard types are
//! shown the way Python prints them: `datetime`, `date`, `time`, `Decimal`,
//! `UUID`, `OrderedDict`, `defaultdict`, sets and bytes.

use serde_json::{Map, Value as Json};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;

/// The pickle inside a cache value, if it holds one: protocol 2 or newer,
/// bare or behind Flask-Caching's `!`.
pub fn payload(bytes: &[u8]) -> Option<&[u8]> {
    let body = bytes.strip_prefix(b"!").unwrap_or(bytes);
    (body.len() >= 3 && body[0] == 0x80 && (2..=5).contains(&body[1])).then_some(body)
}

/// The pickled value as JSON, or why it could not be read.
pub fn decode(bytes: &[u8]) -> Result<Json, String> {
    let mut machine = Machine::new(bytes);
    let root = machine.run()?;
    Ok(machine.json(root, 0))
}

/// Above this many objects a pickle is not shown decoded.
const MAX_OBJECTS: usize = 5_000_000;
/// Deeper nesting than this is cut.
const MAX_DEPTH: usize = 200;
/// JSON values written at most: objects shared through the memo are
/// written once per reference, so a small pickle could expand without end.
const MAX_OUTPUT: usize = 1_000_000;

enum Obj {
    None,
    Bool(bool),
    Int(i64),
    /// An integer too big for i64, in decimal.
    BigInt(String),
    Float(f64),
    Str(String),
    Bytes(Vec<u8>),
    List(Vec<usize>),
    Tuple(Vec<usize>),
    Dict(Vec<(usize, usize)>),
    Set(Vec<usize>),
    FrozenSet(Vec<usize>),
    Global(String, String),
    /// `callable(*args)`, with whatever was added to it afterwards.
    Instance {
        callable: usize,
        args: usize,
        state: Option<usize>,
        items: Vec<(usize, usize)>,
        list: Vec<usize>,
    },
    Persistent(usize),
}

enum Item {
    Mark,
    Obj(usize),
}

struct Machine<'a> {
    data: &'a [u8],
    at: usize,
    objects: Vec<Obj>,
    stack: Vec<Item>,
    memo: HashMap<u32, usize>,
    /// JSON values still to write (see MAX_OUTPUT).
    budget: Cell<usize>,
    /// The containers being written, outermost first, to spot cycles.
    path: RefCell<Vec<usize>>,
}

impl<'a> Machine<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            at: 0,
            objects: Vec::new(),
            stack: Vec::new(),
            memo: HashMap::new(),
            budget: Cell::new(MAX_OUTPUT),
            path: RefCell::new(Vec::new()),
        }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self
            .at
            .checked_add(n)
            .filter(|end| *end <= self.data.len())
            .ok_or("The pickle ends early")?;
        let out = &self.data[self.at..end];
        self.at = end;
        Ok(out)
    }

    fn byte(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }

    fn le(&mut self, n: usize) -> Result<u64, String> {
        Ok(self
            .take(n)?
            .iter()
            .rev()
            .fold(0u64, |acc, b| (acc << 8) | u64::from(*b)))
    }

    fn line(&mut self) -> Result<&'a [u8], String> {
        let rest = &self.data[self.at..];
        let end = rest
            .iter()
            .position(|b| *b == b'\n')
            .ok_or("The pickle ends early")?;
        self.at += end + 1;
        Ok(&rest[..end])
    }

    fn sized(&mut self, n: u64) -> Result<&'a [u8], String> {
        let n = usize::try_from(n).map_err(|_| "A value is too large")?;
        self.take(n)
    }

    fn new_obj(&mut self, obj: Obj) -> Result<usize, String> {
        if self.objects.len() >= MAX_OBJECTS {
            return Err("The pickle is too large to show".into());
        }
        self.objects.push(obj);
        Ok(self.objects.len() - 1)
    }

    fn push(&mut self, obj: Obj) -> Result<(), String> {
        let id = self.new_obj(obj)?;
        self.stack.push(Item::Obj(id));
        Ok(())
    }

    fn pop(&mut self) -> Result<usize, String> {
        match self.stack.pop() {
            Some(Item::Obj(id)) => Ok(id),
            Some(Item::Mark) => Err("The pickle is malformed (unexpected mark)".into()),
            None => Err("The pickle is malformed (empty stack)".into()),
        }
    }

    fn top(&self) -> Result<usize, String> {
        match self.stack.last() {
            Some(Item::Obj(id)) => Ok(*id),
            _ => Err("The pickle is malformed (no object on the stack)".into()),
        }
    }

    /// Everything above the last mark, which is removed.
    fn pop_mark(&mut self) -> Result<Vec<usize>, String> {
        let at = self
            .stack
            .iter()
            .rposition(|i| matches!(i, Item::Mark))
            .ok_or("The pickle is malformed (no mark)")?;
        let items = self
            .stack
            .split_off(at + 1)
            .into_iter()
            .map(|i| match i {
                Item::Obj(id) => id,
                Item::Mark => unreachable!("rposition found the last mark"),
            })
            .collect();
        self.stack.pop();
        Ok(items)
    }

    fn memo_get(&mut self, key: u32) -> Result<(), String> {
        let id = *self
            .memo
            .get(&key)
            .ok_or_else(|| format!("The pickle refers to a missing memo entry {key}"))?;
        self.stack.push(Item::Obj(id));
        Ok(())
    }

    fn memo_put(&mut self, key: u32) -> Result<(), String> {
        let id = self.top()?;
        self.memo.insert(key, id);
        Ok(())
    }

    fn append(&mut self, target: usize, values: Vec<usize>) -> Result<(), String> {
        match &mut self.objects[target] {
            Obj::List(list) => list.extend(values),
            Obj::Set(set) => set.extend(values),
            Obj::Instance { list, .. } => list.extend(values),
            _ => return Err("The pickle appends to something that is not a list".into()),
        }
        Ok(())
    }

    fn set_items(&mut self, target: usize, values: Vec<usize>) -> Result<(), String> {
        if !values.len().is_multiple_of(2) {
            return Err("The pickle is malformed (odd number of dict items)".into());
        }
        let pairs = values.chunks(2).map(|p| (p[0], p[1]));
        match &mut self.objects[target] {
            Obj::Dict(dict) => dict.extend(pairs),
            Obj::Instance { items, .. } => items.extend(pairs),
            _ => return Err("The pickle sets items on something that is not a dict".into()),
        }
        Ok(())
    }

    fn text(bytes: &[u8]) -> Result<String, String> {
        String::from_utf8(bytes.to_vec()).map_err(|_| "A pickled string is not UTF-8".to_string())
    }

    fn run(&mut self) -> Result<usize, String> {
        loop {
            let op = self.byte()?;
            match op {
                0x80 => {
                    self.byte()?;
                }
                0x95 => {
                    self.take(8)?;
                }
                b'.' => return self.pop(),
                b'(' => self.stack.push(Item::Mark),
                b'0' => match self.stack.pop() {
                    Some(_) => {}
                    None => return Err("The pickle is malformed (pop on empty stack)".into()),
                },
                b'1' => {
                    self.pop_mark()?;
                }
                b'2' => {
                    let top = self.top()?;
                    self.stack.push(Item::Obj(top));
                }
                b'N' => self.push(Obj::None)?,
                0x88 => self.push(Obj::Bool(true))?,
                0x89 => self.push(Obj::Bool(false))?,
                b'I' => {
                    let line = Self::text(self.line()?)?;
                    let obj = match line.as_str() {
                        "00" => Obj::Bool(false),
                        "01" => Obj::Bool(true),
                        n => n.parse().map(Obj::Int).unwrap_or(Obj::BigInt(n.to_owned())),
                    };
                    self.push(obj)?;
                }
                b'J' => {
                    let n = self.le(4)? as u32 as i32;
                    self.push(Obj::Int(i64::from(n)))?;
                }
                b'K' => {
                    let n = self.byte()?;
                    self.push(Obj::Int(i64::from(n)))?;
                }
                b'M' => {
                    let n = self.le(2)?;
                    self.push(Obj::Int(n as i64))?;
                }
                b'L' => {
                    let line = Self::text(self.line()?)?;
                    let n = line.trim_end_matches('L');
                    self.push(n.parse().map(Obj::Int).unwrap_or(Obj::BigInt(n.to_owned())))?;
                }
                0x8a | 0x8b => {
                    let n = if op == 0x8a {
                        u64::from(self.byte()?)
                    } else {
                        self.le(4)?
                    };
                    let bytes = self.sized(n)?;
                    self.push(long_from_le(bytes))?;
                }
                b'F' => {
                    let line = Self::text(self.line()?)?;
                    self.push(Obj::Float(line.trim().parse().unwrap_or(f64::NAN)))?;
                }
                b'G' => {
                    let bytes = self.take(8)?;
                    let n = f64::from_be_bytes(bytes.try_into().expect("8 bytes"));
                    self.push(Obj::Float(n))?;
                }
                b'S' => {
                    let line = self.line()?;
                    self.push(Obj::Str(unquote_repr(line)))?;
                }
                b'T' | b'U' => {
                    let n = if op == b'T' {
                        self.le(4)?
                    } else {
                        u64::from(self.byte()?)
                    };
                    let bytes = self.sized(n)?;
                    // Python 2 `str`: text when it is, bytes otherwise.
                    self.push(match String::from_utf8(bytes.to_vec()) {
                        Ok(text) => Obj::Str(text),
                        Err(_) => Obj::Bytes(bytes.to_vec()),
                    })?;
                }
                b'V' => {
                    let line = self.line()?;
                    self.push(Obj::Str(raw_unicode_escape(line)))?;
                }
                b'X' | 0x8c | 0x8d => {
                    let n = match op {
                        b'X' => self.le(4)?,
                        0x8c => u64::from(self.byte()?),
                        _ => self.le(8)?,
                    };
                    let bytes = self.sized(n)?;
                    self.push(Obj::Str(String::from_utf8_lossy(bytes).into_owned()))?;
                }
                b'B' | b'C' | 0x8e | 0x96 => {
                    let n = match op {
                        b'B' => self.le(4)?,
                        b'C' => u64::from(self.byte()?),
                        _ => self.le(8)?,
                    };
                    let bytes = self.sized(n)?;
                    self.push(Obj::Bytes(bytes.to_vec()))?;
                }
                b']' => self.push(Obj::List(Vec::new()))?,
                b'l' => {
                    let items = self.pop_mark()?;
                    self.push(Obj::List(items))?;
                }
                b'a' => {
                    let value = self.pop()?;
                    let target = self.top()?;
                    self.append(target, vec![value])?;
                }
                b'e' => {
                    let values = self.pop_mark()?;
                    let target = self.top()?;
                    self.append(target, values)?;
                }
                b')' => self.push(Obj::Tuple(Vec::new()))?,
                b't' => {
                    let items = self.pop_mark()?;
                    self.push(Obj::Tuple(items))?;
                }
                0x85..=0x87 => {
                    let n = usize::from(op - 0x84);
                    let mut items = Vec::with_capacity(n);
                    for _ in 0..n {
                        items.push(self.pop()?);
                    }
                    items.reverse();
                    self.push(Obj::Tuple(items))?;
                }
                b'}' => self.push(Obj::Dict(Vec::new()))?,
                b'd' => {
                    let items = self.pop_mark()?;
                    let id = self.new_obj(Obj::Dict(Vec::new()))?;
                    self.set_items(id, items)?;
                    self.stack.push(Item::Obj(id));
                }
                b's' => {
                    let value = self.pop()?;
                    let key = self.pop()?;
                    let target = self.top()?;
                    self.set_items(target, vec![key, value])?;
                }
                b'u' => {
                    let items = self.pop_mark()?;
                    let target = self.top()?;
                    self.set_items(target, items)?;
                }
                0x8f => self.push(Obj::Set(Vec::new()))?,
                0x90 => {
                    let items = self.pop_mark()?;
                    let target = self.top()?;
                    self.append(target, items)?;
                }
                0x91 => {
                    let items = self.pop_mark()?;
                    self.push(Obj::FrozenSet(items))?;
                }
                b'g' => {
                    let line = Self::text(self.line()?)?;
                    let key = line.trim().parse().map_err(|_| "Bad memo key")?;
                    self.memo_get(key)?;
                }
                b'h' => {
                    let key = u32::from(self.byte()?);
                    self.memo_get(key)?;
                }
                b'j' => {
                    let key = self.le(4)? as u32;
                    self.memo_get(key)?;
                }
                b'p' => {
                    let line = Self::text(self.line()?)?;
                    let key = line.trim().parse().map_err(|_| "Bad memo key")?;
                    self.memo_put(key)?;
                }
                b'q' => {
                    let key = u32::from(self.byte()?);
                    self.memo_put(key)?;
                }
                b'r' => {
                    let key = self.le(4)? as u32;
                    self.memo_put(key)?;
                }
                0x94 => {
                    let key = self.memo.len() as u32;
                    self.memo_put(key)?;
                }
                b'c' => {
                    let module = Self::text(self.line()?)?;
                    let name = Self::text(self.line()?)?;
                    self.push(Obj::Global(module, name))?;
                }
                0x93 => {
                    let name = self.pop()?;
                    let module = self.pop()?;
                    let (Obj::Str(module), Obj::Str(name)) =
                        (&self.objects[module], &self.objects[name])
                    else {
                        return Err("The pickle names a global with something not a string".into());
                    };
                    let global = Obj::Global(module.clone(), name.clone());
                    self.push(global)?;
                }
                b'R' => {
                    let args = self.pop()?;
                    let callable = self.pop()?;
                    self.push(instance(callable, args))?;
                }
                0x81 => {
                    let args = self.pop()?;
                    let class = self.pop()?;
                    self.push(instance(class, args))?;
                }
                0x92 => {
                    let _kwargs = self.pop()?;
                    let args = self.pop()?;
                    let class = self.pop()?;
                    self.push(instance(class, args))?;
                }
                b'i' => {
                    let module = Self::text(self.line()?)?;
                    let name = Self::text(self.line()?)?;
                    let items = self.pop_mark()?;
                    let class = self.new_obj(Obj::Global(module, name))?;
                    let args = self.new_obj(Obj::Tuple(items))?;
                    self.push(instance(class, args))?;
                }
                b'o' => {
                    let mut items = self.pop_mark()?;
                    if items.is_empty() {
                        return Err("The pickle is malformed (OBJ without a class)".into());
                    }
                    let class = items.remove(0);
                    let args = self.new_obj(Obj::Tuple(items))?;
                    self.push(instance(class, args))?;
                }
                b'b' => {
                    let state = self.pop()?;
                    let target = self.top()?;
                    // Building a plain container keeps the container.
                    if let Obj::Instance { state: slot, .. } = &mut self.objects[target] {
                        *slot = Some(state);
                    }
                }
                b'P' => {
                    let line = Self::text(self.line()?)?;
                    let id = self.new_obj(Obj::Str(line))?;
                    self.push(Obj::Persistent(id))?;
                }
                b'Q' => {
                    let id = self.pop()?;
                    self.push(Obj::Persistent(id))?;
                }
                0x82..=0x84 => {
                    let n = match op {
                        0x82 => 1,
                        0x83 => 2,
                        _ => 4,
                    };
                    let code = self.le(n)?;
                    self.push(Obj::Global("copyreg extension".into(), code.to_string()))?;
                }
                other => {
                    return Err(format!(
                        "The pickle uses opcode 0x{other:02x}, which is not read here"
                    ));
                }
            }
        }
    }

    // ---- JSON ----

    /// `id` as JSON, within the depth and output limits. A container that
    /// contains itself is written as `"<cycle>"` where it repeats.
    fn json(&self, id: usize, depth: usize) -> Json {
        if depth > MAX_DEPTH || self.budget.get() == 0 {
            return Json::String("…".into());
        }
        self.budget.set(self.budget.get() - 1);
        let container = matches!(
            self.objects[id],
            Obj::List(_)
                | Obj::Tuple(_)
                | Obj::Dict(_)
                | Obj::Set(_)
                | Obj::FrozenSet(_)
                | Obj::Instance { .. }
        );
        if container {
            if self.path.borrow().contains(&id) {
                return Json::String("<cycle>".into());
            }
            self.path.borrow_mut().push(id);
        }
        let out = self.json_of(id, depth);
        if container {
            self.path.borrow_mut().pop();
        }
        out
    }

    fn json_of(&self, id: usize, depth: usize) -> Json {
        let next = depth + 1;
        match &self.objects[id] {
            Obj::None => Json::Null,
            Obj::Bool(b) => Json::Bool(*b),
            Obj::Int(n) => Json::from(*n),
            // JSON numbers stop at 64 bits: bigger integers keep their digits as text.
            Obj::BigInt(n) => n
                .parse::<i64>()
                .map(Json::from)
                .or_else(|_| n.parse::<u64>().map(Json::from))
                .unwrap_or_else(|_| Json::String(n.clone())),
            Obj::Float(f) => serde_json::Number::from_f64(*f)
                .map(Json::Number)
                .unwrap_or_else(|| Json::String(python_float(*f))),
            Obj::Str(s) => Json::String(s.clone()),
            Obj::Bytes(b) => Json::String(bytes_repr(b)),
            Obj::List(items) | Obj::Tuple(items) | Obj::Set(items) | Obj::FrozenSet(items) => {
                Json::Array(items.iter().map(|i| self.json(*i, next)).collect())
            }
            Obj::Dict(pairs) => self.dict(pairs, next),
            Obj::Global(module, name) => Json::String(format!("{module}.{name}")),
            Obj::Persistent(id) => {
                let mut map = Map::new();
                map.insert("__persistent_id__".into(), self.json(*id, next));
                Json::Object(map)
            }
            Obj::Instance {
                callable,
                args,
                state,
                items,
                list,
            } => self.instance_json(*callable, *args, *state, items, list, next),
        }
    }

    fn dict(&self, pairs: &[(usize, usize)], depth: usize) -> Json {
        let mut map = Map::new();
        for (k, v) in pairs {
            map.insert(self.key(*k, depth), self.json(*v, depth));
        }
        Json::Object(map)
    }

    /// A dict key as JSON's string key: strings as they are, other values
    /// the way they print.
    fn key(&self, id: usize, depth: usize) -> String {
        match self.json(id, depth) {
            Json::String(s) => s,
            other => other.to_string(),
        }
    }

    fn class_name(&self, id: usize) -> Option<String> {
        match &self.objects[id] {
            Obj::Global(module, name) => Some(format!("{module}.{name}")),
            _ => None,
        }
    }

    fn args_of(&self, id: usize) -> &[usize] {
        match &self.objects[id] {
            Obj::Tuple(items) | Obj::List(items) => items,
            _ => &[],
        }
    }

    fn instance_json(
        &self,
        callable: usize,
        args: usize,
        state: Option<usize>,
        items: &[(usize, usize)],
        list: &[usize],
        depth: usize,
    ) -> Json {
        let class = self.class_name(callable);
        let mut arg_ids = self.args_of(args).to_vec();
        // copyreg._reconstructor(cls, base, state) and __newobj__(cls, …) name the real class.
        let class = match class.as_deref() {
            Some("copyreg._reconstructor" | "copy_reg._reconstructor" | "copyreg.__newobj__")
                if !arg_ids.is_empty() =>
            {
                let real = arg_ids.remove(0);
                if class.as_deref() == Some("copyreg._reconstructor") {
                    arg_ids.clear();
                }
                self.class_name(real)
            }
            _ => class,
        };
        let name = class.clone().unwrap_or_else(|| "?".into());
        if let Some(shown) = self.known(&name, &arg_ids, state, items, list, depth) {
            return shown;
        }
        let mut map = Map::new();
        map.insert("__class__".into(), Json::String(name));
        if !arg_ids.is_empty() {
            map.insert(
                "args".into(),
                Json::Array(arg_ids.iter().map(|i| self.json(*i, depth)).collect()),
            );
        }
        if let Some(state) = state {
            match self.json(state, depth) {
                // The usual state is the instance's __dict__: show it inline.
                Json::Object(fields) => {
                    for (k, v) in fields {
                        map.entry(k).or_insert(v);
                    }
                }
                other => {
                    map.insert("state".into(), other);
                }
            }
        }
        if !items.is_empty() {
            map.insert("items".into(), self.dict(items, depth));
        }
        if !list.is_empty() {
            map.insert(
                "list".into(),
                Json::Array(list.iter().map(|i| self.json(*i, depth)).collect()),
            );
        }
        Json::Object(map)
    }

    /// Standard library types shown as their value.
    fn known(
        &self,
        class: &str,
        args: &[usize],
        state: Option<usize>,
        items: &[(usize, usize)],
        list: &[usize],
        depth: usize,
    ) -> Option<Json> {
        // Protocol 3+ packs datetimes as bytes; protocol 2 as a latin-1 string.
        let latin1 = || match args.first().map(|a| &self.objects[*a]) {
            Some(Obj::Str(s)) if s.chars().all(|c| (c as u32) < 256) => {
                Some(s.chars().map(|c| c as u8).collect::<Vec<u8>>())
            }
            _ => None,
        };
        let packed = || match args.first().map(|a| &self.objects[*a]) {
            Some(Obj::Bytes(b)) => Some(b.clone()),
            _ => latin1(),
        };
        match class {
            "datetime.datetime" => {
                let b = packed()?;
                (b.len() == 10).then(|| {
                    let us = (u32::from(b[7]) << 16) | (u32::from(b[8]) << 8) | u32::from(b[9]);
                    let mut text = format!(
                        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
                        u16::from(b[0]) << 8 | u16::from(b[1]),
                        b[2],
                        b[3],
                        b[4],
                        b[5],
                        b[6]
                    );
                    if us != 0 {
                        text.push_str(&format!(".{us:06}"));
                    }
                    if let Some(tz) = args.get(1) {
                        text.push_str(&self.timezone(*tz, depth));
                    }
                    Json::String(text)
                })
            }
            "datetime.date" => {
                let b = packed()?;
                (b.len() == 4).then(|| {
                    Json::String(format!(
                        "{:04}-{:02}-{:02}",
                        u16::from(b[0]) << 8 | u16::from(b[1]),
                        b[2],
                        b[3]
                    ))
                })
            }
            "datetime.time" => {
                let b = packed()?;
                (b.len() == 6).then(|| {
                    let us = (u32::from(b[3]) << 16) | (u32::from(b[4]) << 8) | u32::from(b[5]);
                    let mut text = format!("{:02}:{:02}:{:02}", b[0], b[1], b[2]);
                    if us != 0 {
                        text.push_str(&format!(".{us:06}"));
                    }
                    Json::String(text)
                })
            }
            "datetime.timedelta" => {
                let n: Vec<i64> = args
                    .iter()
                    .map(|a| match &self.objects[*a] {
                        Obj::Int(n) => *n,
                        _ => 0,
                    })
                    .collect();
                let (days, secs, us) = (
                    n.first().copied().unwrap_or(0),
                    n.get(1).copied().unwrap_or(0),
                    n.get(2).copied().unwrap_or(0),
                );
                let seconds = days * 86_400 + secs;
                Some(Json::String(if us == 0 {
                    format!("{seconds}s")
                } else {
                    format!("{seconds}.{:06}s", us.unsigned_abs())
                }))
            }
            "decimal.Decimal" => match args.first().map(|a| &self.objects[*a]) {
                Some(Obj::Str(s)) => Some(
                    s.parse::<serde_json::Number>()
                        .map(Json::Number)
                        .unwrap_or_else(|_| Json::String(s.clone())),
                ),
                _ => None,
            },
            "uuid.UUID" => {
                let state = state?;
                let Obj::Dict(pairs) = &self.objects[state] else {
                    return None;
                };
                pairs.iter().find_map(|(k, v)| {
                    let is_int = matches!(&self.objects[*k], Obj::Str(s) if s == "int");
                    let digits = match &self.objects[*v] {
                        Obj::Int(n) => n.to_string(),
                        Obj::BigInt(n) => n.clone(),
                        _ => return None,
                    };
                    is_int
                        .then(|| uuid_text(&digits))
                        .flatten()
                        .map(Json::String)
                })
            }
            "collections.OrderedDict" | "collections.defaultdict" | "builtins.dict" => {
                if items.is_empty() {
                    // OrderedDict(list_of_pairs) in older protocols.
                    let pairs = args.first().map(|a| self.json(*a, depth))?;
                    if let Json::Array(pairs) = pairs {
                        let mut map = Map::new();
                        for pair in pairs {
                            match pair {
                                Json::Array(kv) if kv.len() == 2 => {
                                    let key = match &kv[0] {
                                        Json::String(s) => s.clone(),
                                        other => other.to_string(),
                                    };
                                    map.insert(key, kv[1].clone());
                                }
                                _ => {}
                            }
                        }
                        return Some(Json::Object(map));
                    }
                    Some(Json::Object(Map::new()))
                } else {
                    Some(self.dict(items, depth))
                }
            }
            "builtins.set" | "__builtin__.set" | "builtins.frozenset" | "builtins.list" => {
                let from_args = args.first().map(|a| self.json(*a, depth));
                let mut out = match from_args {
                    Some(Json::Array(items)) => items,
                    _ => Vec::new(),
                };
                out.extend(list.iter().map(|i| self.json(*i, depth)));
                Some(Json::Array(out))
            }
            "_codecs.encode" => {
                // Protocol 2 bytes: encode(str, 'latin1').
                let bytes = latin1()?;
                Some(Json::String(bytes_repr(&bytes)))
            }
            "builtins.bytearray" | "__builtin__.bytearray" => match args.first() {
                Some(a) => Some(self.json(*a, depth)),
                None => Some(Json::String("b''".into())),
            },
            _ => None,
        }
    }

    fn timezone(&self, tz: usize, depth: usize) -> String {
        match &self.objects[tz] {
            Obj::Instance { callable, args, .. } => match self.class_name(*callable).as_deref() {
                Some("datetime.timezone") => {
                    // timezone(timedelta(seconds=…)): UTC is +00:00.
                    let offset = self
                        .args_of(*args)
                        .first()
                        .map(|d| self.json(*d, depth))
                        .and_then(|d| d.as_str().map(str::to_owned))
                        .and_then(|d| d.trim_end_matches('s').parse::<f64>().ok())
                        .unwrap_or(0.) as i64;
                    let sign = if offset < 0 { '-' } else { '+' };
                    let offset = offset.abs();
                    format!("{sign}{:02}:{:02}", offset / 3600, offset % 3600 / 60)
                }
                Some(name) if name.starts_with("pytz") || name.contains("zoneinfo") => {
                    let zone = self
                        .args_of(*args)
                        .first()
                        .map(|z| self.json(*z, depth))
                        .and_then(|z| z.as_str().map(str::to_owned))
                        .unwrap_or_default();
                    if zone.is_empty() || zone == "UTC" {
                        "Z".into()
                    } else {
                        format!(" {zone}")
                    }
                }
                _ => String::new(),
            },
            _ => String::new(),
        }
    }
}

fn instance(callable: usize, args: usize) -> Obj {
    Obj::Instance {
        callable,
        args,
        state: None,
        items: Vec::new(),
        list: Vec::new(),
    }
}

/// A little-endian two's complement integer (LONG1 / LONG4).
fn long_from_le(bytes: &[u8]) -> Obj {
    if bytes.is_empty() {
        return Obj::Int(0);
    }
    if bytes.len() <= 8 {
        let negative = bytes[bytes.len() - 1] & 0x80 != 0;
        let mut buf = if negative { [0xff; 8] } else { [0; 8] };
        buf[..bytes.len()].copy_from_slice(bytes);
        return Obj::Int(i64::from_le_bytes(buf));
    }
    // Big: magnitude in base 1e9 limbs.
    let negative = bytes[bytes.len() - 1] & 0x80 != 0;
    let mut magnitude: Vec<u8> = bytes.to_vec();
    if negative {
        // Two's complement → magnitude: invert and add one.
        let mut carry = true;
        for b in magnitude.iter_mut() {
            *b = !*b;
            if carry {
                let (v, overflow) = b.overflowing_add(1);
                *b = v;
                carry = overflow;
            }
        }
    }
    let mut limbs: Vec<u32> = vec![0];
    for byte in magnitude.iter().rev() {
        let mut carry = u64::from(*byte);
        for limb in limbs.iter_mut() {
            let value = u64::from(*limb) * 256 + carry;
            *limb = (value % 1_000_000_000) as u32;
            carry = value / 1_000_000_000;
        }
        while carry > 0 {
            limbs.push((carry % 1_000_000_000) as u32);
            carry /= 1_000_000_000;
        }
    }
    let mut text = String::new();
    if negative {
        text.push('-');
    }
    let mut iter = limbs.iter().rev();
    if let Some(first) = iter.next() {
        text.push_str(&first.to_string());
    }
    for limb in iter {
        text.push_str(&format!("{limb:09}"));
    }
    Obj::BigInt(text)
}

/// Python's `repr` of bytes: `b'…'`.
fn bytes_repr(bytes: &[u8]) -> String {
    let mut out = String::from("b'");
    for &b in bytes {
        match b {
            b'\\' => out.push_str("\\\\"),
            b'\'' => out.push_str("\\'"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            0x20..=0x7e => out.push(b as char),
            _ => out.push_str(&format!("\\x{b:02x}")),
        }
    }
    out.push('\'');
    out
}

fn python_float(f: f64) -> String {
    if f.is_nan() {
        "nan".into()
    } else if f > 0. {
        "inf".into()
    } else {
        "-inf".into()
    }
}

/// A protocol 0 `S'…'` string literal without its quotes.
fn unquote_repr(line: &[u8]) -> String {
    let text = String::from_utf8_lossy(line);
    let inner = text
        .strip_prefix('\'')
        .and_then(|t| t.strip_suffix('\''))
        .or_else(|| text.strip_prefix('"').and_then(|t| t.strip_suffix('"')))
        .unwrap_or(&text);
    inner.replace("\\'", "'").replace("\\\\", "\\")
}

/// Protocol 0 unicode: `\uXXXX` escapes.
fn raw_unicode_escape(line: &[u8]) -> String {
    let text = String::from_utf8_lossy(line);
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' && chars.peek() == Some(&'u') {
            chars.next();
            let hex: String = chars.by_ref().take(4).collect();
            match u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                Some(ch) => out.push(ch),
                None => {
                    out.push_str("\\u");
                    out.push_str(&hex);
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// A UUID's 128-bit integer (decimal) as `8-4-4-4-12` hex.
fn uuid_text(decimal: &str) -> Option<String> {
    let n: u128 = decimal.parse().ok()?;
    let hex = format!("{n:032x}");
    Some(format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_plain_containers_and_scalars() {
        // {'a': 1, 'b': [1.5, None, True], 'c': 'çay', 'd': (1, 2), 'n': -300, 'big': 2**70}
        let value = decode(&build_sample()).unwrap();
        assert_eq!(
            value,
            json!({"a": 1, "b": [1.5, null, true], "c": "çay", "d": [1, 2], "n": -300, "big": 1180591620717411303424u128.to_string()})
        );
    }

    /// The same dict, written opcode by opcode (protocol 4).
    fn build_sample() -> Vec<u8> {
        let mut p = vec![0x80, 4];
        p.push(b'}'); // {}
        p.push(0x94);
        p.push(b'(');
        let s = |p: &mut Vec<u8>, text: &str| {
            p.push(0x8c);
            p.push(text.len() as u8);
            p.extend_from_slice(text.as_bytes());
        };
        s(&mut p, "a");
        p.extend([b'K', 1]);
        s(&mut p, "b");
        p.push(b']');
        p.push(b'(');
        p.push(b'G');
        p.extend(1.5f64.to_be_bytes());
        p.push(b'N');
        p.push(0x88);
        p.push(b'e');
        s(&mut p, "c");
        s(&mut p, "çay");
        s(&mut p, "d");
        p.extend([b'K', 1, b'K', 2, 0x86]);
        s(&mut p, "n");
        p.push(b'J');
        p.extend((-300i32).to_le_bytes());
        s(&mut p, "big");
        // 2**70 as LONG1: 9 bytes little-endian.
        p.extend([0x8a, 9, 0, 0, 0, 0, 0, 0, 0, 0, 0x40]);
        p.push(b'u');
        p.push(b'.');
        p
    }

    #[test]
    fn flask_cache_values_and_memo_references() {
        // "!" + pickle of ['x', 'x'] where the second 'x' is a memo reference.
        let mut p = b"!".to_vec();
        p.extend([
            0x80, 4, b']', 0x94, b'(', 0x8c, 1, b'x', 0x94, b'h', 1, b'e', b'.',
        ]);
        let body = payload(&p).unwrap();
        assert_eq!(decode(body).unwrap(), json!(["x", "x"]));
        assert!(payload(b"plain text").is_none());
        assert!(payload(b"!").is_none());
    }

    #[test]
    fn datetimes_and_other_objects_stay_data() {
        // datetime.datetime(2026, 11, 28, 10, 30, 5, 123) via STACK_GLOBAL + REDUCE.
        let mut p = vec![0x80, 4];
        let s = |p: &mut Vec<u8>, text: &str| {
            p.push(0x8c);
            p.push(text.len() as u8);
            p.extend_from_slice(text.as_bytes());
        };
        s(&mut p, "datetime");
        s(&mut p, "datetime");
        p.push(0x93);
        p.extend([b'C', 10, 0x07, 0xea, 11, 28, 10, 30, 5, 0, 0, 123]);
        p.push(0x85);
        p.push(b'R');
        p.push(b'.');
        assert_eq!(decode(&p).unwrap(), json!("2026-11-28T10:30:05.000123"));

        // app.models.User() with BUILD state {'id': 7}.
        let mut p = vec![0x80, 4];
        s(&mut p, "app.models");
        s(&mut p, "User");
        p.push(0x93);
        p.push(b')');
        p.push(0x81);
        p.push(b'}');
        s(&mut p, "id");
        p.extend([b'K', 7]);
        p.push(b's');
        p.push(b'b');
        p.push(b'.');
        assert_eq!(
            decode(&p).unwrap(),
            json!({"__class__": "app.models.User", "id": 7})
        );
    }

    #[test]
    fn shared_and_cyclic_objects_stay_small() {
        // l = []; l.append(l); l.append(l): a list holding itself twice.
        let p = [0x80, 4, b']', 0x94, b'(', b'h', 0, b'h', 0, b'e', b'.'];
        assert_eq!(decode(&p).unwrap(), json!(["<cycle>", "<cycle>"]));
        // 60 levels of [x, x] built from memo references: 2^60 leaves if
        // every reference were written out.
        let mut p = vec![0x80, 4, b'N', 0x94];
        for level in 0..60u8 {
            p.extend([b'h', level, b'h', level, 0x86, 0x94]);
        }
        p.push(b'.');
        let started = std::time::Instant::now();
        let json = decode(&p).unwrap().to_string();
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        assert!(json.contains('…'), "the output is cut at the budget");
    }

    #[test]
    fn malformed_pickles_fail_instead_of_panicking() {
        assert!(decode(&[0x80, 4]).is_err());
        assert!(decode(&[0x80, 4, b'h', 9, b'.']).is_err());
        assert!(decode(&[0x80, 4, b'e', b'.']).is_err());
        assert!(decode(&[0x80, 4, 0x97, b'.']).is_err());
        assert!(decode(&[0x80, 4, b'B', 0xff, 0xff, 0xff, 0x7f]).is_err());
    }
}
