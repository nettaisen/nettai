//! Minimal safetensors reader (zero external parser crates).

use std::collections::HashMap;

/// A tensor's element type, as the file names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dtype {
    F32,
    I64,
    I32,
    I16,
    I8,
    U8,
    Bool,
}

impl Dtype {
    fn named(name: &str) -> Option<Dtype> {
        Some(match name {
            "F32" => Dtype::F32,
            "I64" => Dtype::I64,
            "I32" => Dtype::I32,
            "I16" => Dtype::I16,
            "I8" => Dtype::I8,
            "U8" => Dtype::U8,
            "BOOL" => Dtype::Bool,
            _ => return None,
        })
    }

    pub fn size(self) -> usize {
        match self {
            Dtype::F32 | Dtype::I32 => 4,
            Dtype::I64 => 8,
            Dtype::I16 => 2,
            Dtype::I8 | Dtype::U8 | Dtype::Bool => 1,
        }
    }
}

/// A tensor of a file: its type, shape and bytes.
#[derive(Clone, Debug)]
pub struct Tensor<'a> {
    pub dtype: Dtype,
    pub shape: Vec<usize>,
    pub bytes: &'a [u8],
}

impl Tensor<'_> {
    /// Its elements.
    pub fn len(&self) -> usize {
        self.shape.iter().product()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Its values, of a float32 tensor.
    pub fn f32s(&self) -> Result<Vec<f32>, String> {
        if self.dtype != Dtype::F32 {
            return Err(format!("a {:?} tensor where float32 is wanted", self.dtype));
        }
        Ok(self.bytes.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect())
    }

    /// Its values as integers, of an integer or bool tensor.
    pub fn ints(&self) -> Result<Vec<i64>, String> {
        let b = self.bytes;
        Ok(match self.dtype {
            Dtype::F32 => return Err("a float32 tensor where integers are wanted".into()),
            Dtype::I64 => b.as_chunks::<8>().0.iter().map(|c| i64::from_le_bytes(*c)).collect(),
            Dtype::I32 => b.as_chunks::<4>().0.iter().map(|c| i32::from_le_bytes(*c) as i64).collect(),
            Dtype::I16 => b.as_chunks::<2>().0.iter().map(|c| i16::from_le_bytes(*c) as i64).collect(),
            Dtype::I8 => b.iter().map(|&v| v as i8 as i64).collect(),
            Dtype::U8 | Dtype::Bool => b.iter().map(|&v| v as i64).collect(),
        })
    }
}

/// A file's tensors, by name, and its metadata.
#[derive(Clone, Debug)]
pub struct File<'a> {
    pub metadata: HashMap<String, String>,
    pub tensors: HashMap<String, Tensor<'a>>,
}

/// Read a file's header and find its tensors in `bytes`.
pub fn parse(bytes: &[u8]) -> Result<File<'_>, String> {
    let len = bytes.get(..8).ok_or("shorter than a safetensors header")?;
    let len = u64::from_le_bytes(len.try_into().unwrap());
    let end = usize::try_from(len).ok().and_then(|l| l.checked_add(8)).filter(|&e| e <= bytes.len()).ok_or("the header runs past the file's end")?;
    let header: serde_json::Map<String, serde_json::Value> = serde_json::from_slice(&bytes[8..end]).map_err(|e| format!("the header: {e}"))?;
    let data = &bytes[end..];
    let mut out = File { metadata: HashMap::new(), tensors: HashMap::new() };
    for (name, v) in header {
        if name == "__metadata__" {
            let m = v.as_object().ok_or("__metadata__ isn't a table")?;
            for (k, v) in m {
                let v = v.as_str().ok_or_else(|| format!("metadata {k} isn't text"))?;
                out.metadata.insert(k.clone(), v.to_string());
            }
            continue;
        }
        let bad = |why: &str| format!("tensor {name}: {why}");
        let t = v.as_object().ok_or_else(|| bad("not a table"))?;
        let dtype = t.get("dtype").and_then(|d| d.as_str()).ok_or_else(|| bad("no dtype"))?;
        let dtype = Dtype::named(dtype).ok_or_else(|| bad(&format!("a type this reader doesn't read, {dtype}")))?;
        let shape: Vec<usize> = t
            .get("shape")
            .and_then(|s| s.as_array())
            .ok_or_else(|| bad("no shape"))?
            .iter()
            .map(|n| n.as_u64().map(|n| n as usize))
            .collect::<Option<_>>()
            .ok_or_else(|| bad("a shape not of counts"))?;
        let range: Vec<usize> = t
            .get("data_offsets")
            .and_then(|s| s.as_array())
            .ok_or_else(|| bad("no data_offsets"))?
            .iter()
            .map(|n| n.as_u64().map(|n| n as usize))
            .collect::<Option<_>>()
            .ok_or_else(|| bad("data_offsets not of counts"))?;
        let &[from, to] = range.as_slice() else { return Err(bad("data_offsets aren't two")) };
        if from > to || to > data.len() {
            return Err(bad("its data runs past the file's end"));
        }
        let t = Tensor { dtype, shape, bytes: &data[from..to] };
        if t.len() * dtype.size() != to - from {
            return Err(bad("its data isn't its shape's size"));
        }
        out.tensors.insert(name, t);
    }
    Ok(out)
}
