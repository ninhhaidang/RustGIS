//! The most memory the geometry of a document may take as it is read (#5388): a project or layer
//! file of empty or one-point parts (`[],`, `[[]],`) opens to 8 to 28 times its size, where an
//! ordinary one takes 3 at most, so the size of the file doesn't bound it.

use std::cell::Cell;
use std::marker::PhantomData;

use serde::de::{DeserializeSeed, Error as _, SeqAccess, Visitor};
use serde::ser::Error as _;
use serde::{Deserializer, Serialize, Serializer};

use crate::Coord;
use crate::memory::allocation_block;

/// What the document read on this thread may still take.
#[derive(Clone, Copy)]
enum Left {
    /// Read outside [`within`].
    NoLimit,
    Bytes(usize),
    /// It asked for more than was left.
    Passed,
}

thread_local! {
    static LEFT: Cell<Left> = const { Cell::new(Left::NoLimit) };
}

/// The geometry read took more than its limit ([`within`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TooMuch;

/// Runs `read`, which deserializes or serializes a document on this thread, letting every geometry
/// in it take at most `limit` bytes together. The one that would pass it isn't built or written:
/// its serde pass fails, and this returns [`TooMuch`] whatever `read` made of the failure.
pub fn within<T>(limit: usize, read: impl FnOnce() -> T) -> Result<T, TooMuch> {
    struct Restore(Left);
    impl Drop for Restore {
        fn drop(&mut self) {
            LEFT.set(self.0);
        }
    }
    let _restore = Restore(LEFT.replace(Left::Bytes(limit)));
    let read = read();
    if matches!(LEFT.get(), Left::Passed) { Err(TooMuch) } else { Ok(read) }
}

/// Whether a limit is active on this thread.
fn limited() -> bool {
    !matches!(LEFT.get(), Left::NoLimit)
}

/// Counts `bytes` against the limit; false past it.
fn take(bytes: usize) -> bool {
    let left = match LEFT.get() {
        Left::Bytes(left) => left.checked_sub(bytes).map_or(Left::Passed, Left::Bytes),
        left => left,
    };
    LEFT.set(left);
    !matches!(left, Left::Passed)
}

/// The heap bytes [`List`] allocates when deserializing a sequence of `len` items of `T`.
fn list_bytes<T>(len: usize) -> usize {
    if len == 0 {
        0
    } else {
        let cap = len.checked_next_power_of_two().map_or(usize::MAX, |n| n.max(4));
        allocation_block(cap.saturating_mul(size_of::<T>()))
    }
}

/// A list whose items `S` reads, its memory counted before it is allocated.
#[derive(Clone, Copy)]
struct List<S>(S);

impl<'de, S: DeserializeSeed<'de> + Copy> DeserializeSeed<'de> for List<S> {
    type Value = Vec<S::Value>;
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
        d.deserialize_seq(self)
    }
}

impl<'de, S: DeserializeSeed<'de> + Copy> Visitor<'de> for List<S> {
    type Value = Vec<S::Value>;

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a sequence")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut list = Vec::new();
        while let Some(item) = seq.next_element_seed(self.0)? {
            if list.len() == list.capacity() {
                // Grown as `Vec` grows by itself: doubled, from 4.
                let more = if list.is_empty() { 4 } else { list.capacity() };
                let block = |items: usize| allocation_block(items.saturating_mul(size_of::<S::Value>()));
                let grown = block(list.capacity().saturating_add(more)).saturating_sub(block(list.capacity()));
                if !take(grown) {
                    return Err(A::Error::custom("the geometry takes too much memory"));
                }
                list.try_reserve_exact(more).map_err(|_| A::Error::custom("not enough memory to store the geometry"))?;
            }
            list.push(item);
        }
        Ok(list)
    }
}

type Coords = PhantomData<Coord>;

/// [`crate::Geometry::MultiPoint`]'s points.
pub(crate) fn points<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Coord>, D::Error> {
    List::<Coords>(PhantomData).deserialize(d)
}

/// [`crate::Geometry::Line`]'s parts.
pub(crate) fn parts<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Vec<Coord>>, D::Error> {
    List(List::<Coords>(PhantomData)).deserialize(d)
}

/// [`crate::Geometry::Polygon`]'s polygons.
pub(crate) fn polygons<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Vec<Vec<Coord>>>, D::Error> {
    List(List(List::<Coords>(PhantomData))).deserialize(d)
}

/// Counts `v`'s deserialized heap bytes and serializes [`crate::Geometry::MultiPoint`]'s points.
pub(crate) fn write_points<S: Serializer>(v: &[Coord], s: S) -> Result<S::Ok, S::Error> {
    if limited() && !take(list_bytes::<Coord>(v.len())) {
        return Err(S::Error::custom("the geometry takes too much memory"));
    }
    v.serialize(s)
}

/// Counts `v`'s deserialized heap bytes and serializes [`crate::Geometry::Line`]'s parts.
pub(crate) fn write_parts<S: Serializer>(v: &[Vec<Coord>], s: S) -> Result<S::Ok, S::Error> {
    if limited() {
        let bytes = v.iter().fold(list_bytes::<Vec<Coord>>(v.len()), |acc, part| acc.saturating_add(list_bytes::<Coord>(part.len())));
        if !take(bytes) {
            return Err(S::Error::custom("the geometry takes too much memory"));
        }
    }
    v.serialize(s)
}

/// Counts `v`'s deserialized heap bytes and serializes [`crate::Geometry::Polygon`]'s polygons.
pub(crate) fn write_polygons<S: Serializer>(v: &[Vec<Vec<Coord>>], s: S) -> Result<S::Ok, S::Error> {
    if limited() {
        let bytes = v.iter().fold(list_bytes::<Vec<Vec<Coord>>>(v.len()), |acc, poly| {
            poly.iter().fold(acc.saturating_add(list_bytes::<Vec<Coord>>(poly.len())), |acc, ring| {
                acc.saturating_add(list_bytes::<Coord>(ring.len()))
            })
        });
        if !take(bytes) {
            return Err(S::Error::custom("the geometry takes too much memory"));
        }
    }
    v.serialize(s)
}

/// [`write_parts`] of parts given as runs of coordinates (a column chunk's, read in place):
/// counted and written to the byte as the parts' vectors would be.
pub(crate) fn write_runs<'a, S: Serializer>(runs: impl ExactSizeIterator<Item = &'a [Coord]> + Clone, s: S) -> Result<S::Ok, S::Error> {
    if limited() && !take(runs_bytes(runs.clone())) {
        return Err(S::Error::custom("the geometry takes too much memory"));
    }
    s.collect_seq(runs)
}

/// [`write_polygons`] of polygons given as runs of coordinates, as [`write_runs`] writes parts.
pub(crate) fn write_polygon_runs<'a, S, R>(polygons: impl ExactSizeIterator<Item = R> + Clone, s: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
    R: ExactSizeIterator<Item = &'a [Coord]> + Clone,
{
    if limited() {
        let bytes =
            polygons.clone().fold(list_bytes::<Vec<Vec<Coord>>>(polygons.len()), |acc, rings| acc.saturating_add(runs_bytes(rings)));
        if !take(bytes) {
            return Err(S::Error::custom("the geometry takes too much memory"));
        }
    }
    /// One polygon's rings, written as a list of lists.
    struct Rings<R>(R);
    impl<'a, R: ExactSizeIterator<Item = &'a [Coord]> + Clone> Serialize for Rings<R> {
        fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
            s.collect_seq(self.0.clone())
        }
    }
    s.collect_seq(polygons.map(Rings))
}

/// What the vectors of `runs` take as read: the list of them and each run's.
fn runs_bytes<'a>(runs: impl ExactSizeIterator<Item = &'a [Coord]>) -> usize {
    let n = runs.len();
    runs.fold(list_bytes::<Vec<Coord>>(n), |acc, run| acc.saturating_add(list_bytes::<Coord>(run.len())))
}

/// A height or a measure as saved: a number, or `null` for a vertex that has none (NaN, which
/// JSON has no number for).
#[derive(Clone, Copy)]
struct PerVertex;

impl<'de> DeserializeSeed<'de> for PerVertex {
    type Value = f64;
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<f64, D::Error> {
        Ok(<Option<f64> as serde::Deserialize>::deserialize(d)?.unwrap_or(f64::NAN))
    }
}

/// The heights or the measures of a saved feature's vertices ([`crate::Zm`]), counted with the
/// document's geometry.
pub(crate) fn values<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<f64>, D::Error> {
    List(PerVertex).deserialize(d)
}

/// Counts `v`'s deserialized heap bytes and serializes the heights or the measures of a
/// feature's vertices, one without a value (NaN) as `null`.
pub(crate) fn write_values<S: Serializer>(v: &[f64], s: S) -> Result<S::Ok, S::Error> {
    if limited() && !take(list_bytes::<f64>(v.len())) {
        return Err(S::Error::custom("the geometry takes too much memory"));
    }
    s.collect_seq(v.iter().map(|v| v.is_finite().then_some(*v)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Geometry;

    fn read(text: &str) -> serde_json::Result<Vec<Geometry>> {
        serde_json::from_str(text)
    }

    /// What is counted is what the geometry holds, to the byte, for each kind.
    #[test]
    fn the_limit_is_what_the_geometry_holds() {
        let ring = r#"[{"x":0.0,"y":0.0},[1,0],[1,1],[0,1],[0,0]]"#;
        for text in [
            r#"[{"MultiPoint":[[0,0],[1,1]]}]"#.to_string(),
            r#"[{"Line":[[[0,0],[1,1]],[],[[2,2]]]}]"#.to_string(),
            format!(r#"[{{"Polygon":[[{ring},[]],[],[{ring}],[[]],[]]}},{{"Point":[1,2]}},{{"Line":[]}}]"#),
        ] {
            let geometry = read(&text).unwrap();
            let holds: usize = geometry.iter().map(|g| crate::columns::CellBytes::heap_bytes(g, &allocation_block)).sum();
            assert_eq!(within(holds, || read(&text).unwrap()), Ok(geometry.clone()), "{text}");
            assert!(matches!(within(holds - 1, || read(&text).is_err()), Err(TooMuch)), "{text}");
            assert!(within(holds, || serde_json::to_string(&geometry).unwrap()).is_ok(), "{text}");
            assert!(matches!(within(holds - 1, || serde_json::to_string(&geometry).is_err()), Err(TooMuch)), "{text}");
        }
    }

    /// A saved feature's heights and measures count against the document's limit as its
    /// geometry does, read and written: a list of them takes four times its text at most, and
    /// nothing else would bound one given to a feature whose geometry it doesn't fit.
    #[test]
    fn heights_and_measures_count_against_the_limit() {
        let line = (0..64).map(|i| format!("[{i},0]")).collect::<Vec<_>>().join(",");
        let zeros = vec!["0"; 64].join(",");
        let flat = format!(r#"[{{"id":1,"geometry":{{"Line":[[{line}]]}},"attrs":[]}}]"#);
        let tall = format!(r#"[{{"id":1,"geometry":{{"Line":[[{line}]]}},"attrs":[],"z":[{zeros}],"m":[{zeros}]}}]"#);
        let read = |text: &str| serde_json::from_str::<crate::Features>(text);
        let geometry = list_bytes::<Vec<Coord>>(1) + list_bytes::<Coord>(64);
        let lists = 2 * list_bytes::<f64>(64);
        assert_eq!(within(geometry, || read(&flat).is_ok()), Ok(true));
        assert!(matches!(within(geometry + lists - 1, || read(&tall).is_err()), Err(TooMuch)));
        let features = within(geometry + lists, || read(&tall).unwrap()).unwrap();
        assert_eq!(features.zm(0).as_deref().and_then(crate::Zm::z).map(<[f64]>::len), Some(64));
        assert!(within(geometry + lists, || serde_json::to_string(&features).unwrap()).is_ok());
        assert!(matches!(within(geometry + lists - 1, || serde_json::to_string(&features).is_err()), Err(TooMuch)));
    }

    /// The limit is the document's, not each geometry's, and ends with it.
    #[test]
    fn a_documents_geometry_shares_one_limit() {
        let one = r#"{"Line":[[],[],[]]}"#;
        let bytes = allocation_block(4 * size_of::<Vec<Coord>>());
        let three = format!("[{one},{one},{one}]");
        assert!(within(3 * bytes, || read(&three)).unwrap().is_ok());
        assert!(matches!(within(3 * bytes - 1, || read(&three)), Err(TooMuch)));
        assert!(read(&three).is_ok(), "no limit after one that failed");
    }
}
