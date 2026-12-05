//! Layer display effects: blending, masking, display filters, point aggregation and 2.5D
//! extrusion with lighting and shadows.

use serde::{Deserialize, Serialize};

/// How a layer's pixels combine with what's beneath.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Blend {
    #[default]
    Normal,
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
    Difference,
}

impl Blend {
    pub const ALL: [Blend; 7] =
        [Blend::Normal, Blend::Multiply, Blend::Screen, Blend::Overlay, Blend::Darken, Blend::Lighten, Blend::Difference];
    pub fn code(self) -> &'static str {
        match self {
            Blend::Normal => "normal",
            Blend::Multiply => "multiply",
            Blend::Screen => "screen",
            Blend::Overlay => "overlay",
            Blend::Darken => "darken",
            Blend::Lighten => "lighten",
            Blend::Difference => "difference",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Blend::Normal => "Normal",
            Blend::Multiply => "Multiply",
            Blend::Screen => "Screen",
            Blend::Overlay => "Overlay",
            Blend::Darken => "Darken",
            Blend::Lighten => "Lighten",
            Blend::Difference => "Difference",
        }
    }
    pub fn from_code(s: &str) -> Option<Blend> {
        Blend::ALL.into_iter().find(|b| b.code().eq_ignore_ascii_case(s.trim()))
    }
}

/// A scale-dependent filter: between two scales only features matching `where_` draw. When
/// several apply at a scale, a feature must match all of them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DisplayFilter {
    pub name: String,
    /// Applies when zoomed in beyond 1:`min_scale` (out-beyond limit), if set.
    #[serde(default)]
    pub min_scale: Option<f64>,
    /// Applies when zoomed out beyond 1:`max_scale` (in-beyond limit), if set.
    #[serde(default)]
    pub max_scale: Option<f64>,
    #[serde(rename = "where")]
    pub where_: String,
}

impl DisplayFilter {
    pub fn applies(&self, scale: f64) -> bool {
        self.min_scale.is_none_or(|m| scale <= m) && self.max_scale.is_none_or(|m| scale >= m)
    }
}

/// A layer shown only where a raster's values are in a range (#3147): read at its first band, as
/// the map draws that raster. Either end may be open. Past an end the layer fades out over
/// `feather` (in the raster's units) instead of being cut; `inside: false` shows it outside the
/// range instead. Where the raster has no value, the layer is hidden either way.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ValueMask {
    /// The raster layer, by name, as a polygon mask names its layer.
    pub raster: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    #[serde(default = "yes")]
    pub inside: bool,
    #[serde(default)]
    pub feather: f64,
}

impl ValueMask {
    /// Why the range can't mask: an end or the feather that is no number, an end past the other,
    /// or a feather below 0.
    pub fn check(&self) -> Result<(), String> {
        if self.min.iter().chain(&self.max).any(|v| !v.is_finite()) {
            return Err("min and max are numbers, or null for an open end".into());
        }
        if let (Some(lo), Some(hi)) = (self.min, self.max)
            && lo > hi
        {
            return Err(format!("min {lo} is above max {hi}"));
        }
        if !(self.feather.is_finite() && self.feather >= 0.0) {
            return Err("feather is 0 or more, in the raster's units".into());
        }
        Ok(())
    }

    /// How much of the layer shows where the raster's value is `v`: 1 in the range, falling to 0
    /// a feather past either end (at once with no feather), the reverse outside; 0 with no value.
    pub fn share(&self, v: f64) -> f64 {
        if !v.is_finite() {
            return 0.0;
        }
        let edge = |past: f64| match past {
            p if p <= 0.0 => 1.0,
            p if self.feather > 0.0 => (1.0 - p / self.feather).max(0.0),
            _ => 0.0,
        };
        let inside = self.min.map_or(1.0, |lo| edge(lo - v)) * self.max.map_or(1.0, |hi| edge(v - hi));
        if self.inside { inside } else { 1.0 - inside }
    }
}

/// Points drawn as bins coloured by how many fall in each, or as a heat map.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Aggregation {
    pub hexagons: bool,
    /// Bin size in points.
    pub size: f64,
    /// Drawn as a heat map in place of bins (#882 piece 8b, #2522). `hexagons` and `size` are kept
    /// so the Aggregation menu's bins return to them; `layer.aggregation` with a bin shape and no
    /// `size` takes 24 points. A project saving one requires `heat-map`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heat: Option<HeatMap>,
}

impl Aggregation {
    /// Hexagon or square bins `size` points across.
    pub fn bins(hexagons: bool, size: f64) -> Self {
        Aggregation { hexagons, size, heat: None }
    }
}

/// The smallest and largest heat map radius in points, and in metres.
pub const HEAT_RADIUS_POINTS: (f64, f64) = (1.0, 200.0);
pub const HEAT_RADIUS_METRES: (f64, f64) = (0.01, 1_000_000.0);

/// A heat map: each point spreads its weight over a disc of `radius` with a quartic (biweight)
/// kernel, `(1 - (d/r)²)²`, as QGIS's heat map renderer does; the sum at each pixel is coloured on
/// `ramp` from 0 to `max`, the low end fading to transparent so what is beneath shows through.
/// It is worked out again for every frame at the view's resolution, so it follows the zoom.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HeatMap {
    /// The kernel's radius, in points on the page ([`HEAT_RADIUS_POINTS`]), or in metres on the
    /// ground with `metres` ([`HEAT_RADIUS_METRES`]).
    pub radius: f64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub metres: bool,
    /// Each point's weight: a numeric field's name or an expression in the language of
    /// [`rustgis_data::query`]; a point whose weight is no number, or below 0, adds nothing.
    /// None: 1 for every point. An expression is worked out again on every frame, as the heat is,
    /// for each point within a radius of the view.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weight: Option<String>,
    /// The density drawn at the ramp's end; None: the densest pixel of the frame.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    #[serde(default = "heat_ramp")]
    pub ramp: crate::Ramp,
}

fn heat_ramp() -> crate::Ramp {
    crate::Ramp::Inferno
}

impl Default for HeatMap {
    fn default() -> Self {
        HeatMap { radius: 20.0, metres: false, weight: None, max: None, ramp: heat_ramp() }
    }
}

impl HeatMap {
    /// Why the settings can't be drawn, if they can't: a radius outside its range, or a maximum
    /// that isn't a number above 0.
    pub fn check(&self) -> Result<(), String> {
        let (lo, hi) = if self.metres { HEAT_RADIUS_METRES } else { HEAT_RADIUS_POINTS };
        if !(self.radius.is_finite() && (lo..=hi).contains(&self.radius)) {
            let unit = if self.metres { "metres" } else { "points" };
            return Err(format!("radius is {lo} to {hi} {unit}"));
        }
        if self.max.is_some_and(|m| !(m.is_finite() && m > 0.0)) {
            return Err("max is a number above 0, or null for the densest pixel of the view".into());
        }
        Ok(())
    }

    /// The radius drawn: the saved one held to its range (a file edited by hand may hold any
    /// number; not a number: the default), as [`HeatMap::check`] would have it.
    pub fn drawn_radius(&self) -> f64 {
        let (lo, hi) = if self.metres { HEAT_RADIUS_METRES } else { HEAT_RADIUS_POINTS };
        if self.radius.is_finite() {
            self.radius.clamp(lo, hi)
        } else if self.metres {
            1000.0
        } else {
            HeatMap::default().radius
        }
    }

    /// The maximum drawn: the saved one when it is a number above 0, else the densest place.
    pub fn drawn_max(&self) -> Option<f64> {
        self.max.filter(|m| m.is_finite() && *m > 0.0)
    }

    /// The kernel's value at `d2`, the squared distance over the squared radius: 1 at the
    /// centre, 0 from the radius on.
    pub fn kernel(d2: f32) -> f32 {
        if d2 >= 1.0 {
            0.0
        } else {
            let k = 1.0 - d2;
            k * k
        }
    }
}

/// How polygons rise above the map, drawn as an oblique 2.5D view.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Extrusion {
    /// Height in metres from this field, else `height`.
    #[serde(default)]
    pub field: Option<String>,
    #[serde(default)]
    pub height: f64,
    /// Heights are multiplied by this.
    #[serde(default = "one")]
    pub factor: f64,
    /// Walls facing away from the viewer aren't drawn.
    #[serde(default = "yes")]
    pub face_culling: bool,
    /// Walls are shaded by the way they face the light.
    #[serde(default = "yes")]
    pub lighting: bool,
    /// Extruded shapes cast a shadow on the map.
    #[serde(default)]
    pub shadows: bool,
    /// Base in metres from this field, else `base`: walls rise from it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_field: Option<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub base: f64,
}

fn is_zero(v: &f64) -> bool {
    *v == 0.0
}

/// The columns of a dataset an extrusion reads, found once per layer.
#[derive(Clone, Copy, Debug, Default)]
pub struct ExtrusionColumns {
    pub height: Option<usize>,
    pub base: Option<usize>,
}

impl Default for Extrusion {
    fn default() -> Self {
        Self { field: None, height: 0.0, factor: 1.0, face_culling: true, lighting: true, shadows: false, base_field: None, base: 0.0 }
    }
}

impl Extrusion {
    /// The columns of `ds` this extrusion reads; find them once, then use `metres_at`.
    pub fn columns(&self, ds: &rustgis_data::Dataset) -> ExtrusionColumns {
        ExtrusionColumns {
            height: self.field.as_deref().and_then(|f| ds.field_index(f)),
            base: self.base_field.as_deref().and_then(|f| ds.field_index(f)),
        }
    }

    /// How high (metres) feature `row` of `ds` is extruded, with its columns `c` found already:
    /// its height field, else `height`, times `factor`.
    pub fn metres_at(&self, ds: &rustgis_data::Dataset, row: usize, c: ExtrusionColumns) -> f64 {
        c.height.and_then(|i| ds.value(row, i).as_f64()).filter(|v| v.is_finite()).unwrap_or(self.height) * self.factor
    }

    /// How high (metres) the walls of feature `row` of `ds` start: its base field, else `base`
    /// when the value is no number (empty, or text that isn't one), like the height; times
    /// `factor`, with its columns `c` found already. The result is 0 when it is no finite number
    /// or negative.
    pub fn base_metres_at(&self, ds: &rustgis_data::Dataset, row: usize, c: ExtrusionColumns) -> f64 {
        let b = c.base.and_then(|i| ds.value(row, i).as_f64()).filter(|v| v.is_finite()).unwrap_or(self.base) * self.factor;
        if b.is_finite() && b > 0.0 { b } else { 0.0 }
    }
}

fn one() -> f64 {
    1.0
}

fn yes() -> bool {
    true
}

#[cfg(test)]
mod value_mask_tests {
    use super::ValueMask;

    fn mask(min: Option<f64>, max: Option<f64>, inside: bool, feather: f64) -> ValueMask {
        ValueMask { raster: "slope".into(), min, max, inside, feather }
    }

    #[test]
    fn a_layer_fades_out_a_feather_past_either_end() {
        let m = mask(Some(20.0), Some(40.0), true, 5.0);
        let shares = [10.0, 15.0, 17.5, 20.0, 30.0, 40.0, 42.5, 45.0, 50.0].map(|v| m.share(v));
        assert_eq!(shares, [0.0, 0.0, 0.5, 1.0, 1.0, 1.0, 0.5, 0.0, 0.0]);
        let outside = ValueMask { inside: false, ..m.clone() };
        assert_eq!([17.5, 30.0, 50.0].map(|v| outside.share(v)), [0.5, 0.0, 1.0], "the reverse outside");
        let cut = mask(Some(25.0), None, true, 0.0);
        assert_eq!([24.999, 25.0, 1e9].map(|v| cut.share(v)), [0.0, 1.0, 1.0], "no feather: cut at the end, the other open");
        for m in [m, outside, cut, mask(None, None, false, 0.0)] {
            assert_eq!(m.share(f64::NAN), 0.0, "no value hides the layer either way");
        }
    }

    #[test]
    fn a_saved_value_mask_reads_back_and_its_defaults_are_inside_with_no_feather() {
        let m = mask(Some(300.0), None, false, 50.0);
        assert_eq!(serde_json::from_str::<ValueMask>(&serde_json::to_string(&m).unwrap()).unwrap(), m);
        let plain: ValueMask = serde_json::from_str(r#"{"raster":"dem"}"#).unwrap();
        assert_eq!(plain, ValueMask { raster: "dem".into(), min: None, max: None, inside: true, feather: 0.0 });
    }
}

#[cfg(test)]
mod extrusion_tests {
    use super::*;
    use rustgis_data::{Dataset, Field, FieldType, GeometryType, Value};

    fn rows(values: Vec<Value>) -> Dataset {
        let mut ds = Dataset::new("b", GeometryType::Polygon, vec![Field::new("b", FieldType::Double)]);
        for v in values {
            ds.push(None, vec![v]);
        }
        ds
    }

    #[test]
    fn a_base_comes_from_its_field_else_the_constant_times_the_factor() {
        let ds = rows(vec![Value::Float(10.0), Value::Null, Value::Text("4".into())]);
        let x = Extrusion { base_field: Some("b".into()), base: 3.0, factor: 2.0, ..Extrusion::default() };
        assert_eq!(x.base_metres_at(&ds, 0, x.columns(&ds)), 20.0, "from the field, with the factor");
        assert_eq!(x.base_metres_at(&ds, 1, x.columns(&ds)), 6.0, "no value: the constant, with the factor");
        assert_eq!(x.base_metres_at(&ds, 2, x.columns(&ds)), 8.0, "a number in text");
        let constant = Extrusion { base: 5.0, ..Extrusion::default() };
        assert_eq!(constant.base_metres_at(&ds, 0, constant.columns(&ds)), 5.0, "no field: the constant");
        let unknown = Extrusion { base_field: Some("nope".into()), base: 5.0, ..Extrusion::default() };
        assert_eq!(unknown.base_metres_at(&ds, 0, unknown.columns(&ds)), 5.0, "a field the layer lacks: the constant");
        assert_eq!(
            {
                let none = Extrusion::default();
                none.base_metres_at(&ds, 0, none.columns(&ds))
            },
            0.0,
            "no base: the ground"
        );
    }

    #[test]
    fn a_base_that_is_no_number_or_is_negative_is_the_ground() {
        let ds = rows(vec![Value::Text("tall".into()), Value::Float(f64::NAN), Value::Null, Value::Float(-4.0)]);
        let x = Extrusion { base_field: Some("b".into()), ..Extrusion::default() };
        for row in 0..4 {
            assert_eq!(x.base_metres_at(&ds, row, x.columns(&ds)), 0.0, "row {row}");
        }
        for (base, factor) in [(-1.0, 1.0), (f64::NAN, 1.0), (f64::INFINITY, 1.0), (5.0, -1.0), (5.0, f64::NAN)] {
            let x = Extrusion { base, factor, ..Extrusion::default() };
            assert_eq!(x.base_metres_at(&ds, 0, x.columns(&ds)), 0.0, "base {base}, factor {factor}");
        }
    }

    #[test]
    fn a_saved_extrusion_keeps_its_base_and_an_older_one_has_none() {
        let x = Extrusion { height: 30.0, base_field: Some("floor".into()), base: 12.5, ..Extrusion::default() };
        let back: Extrusion = serde_json::from_str(&serde_json::to_string(&x).unwrap()).unwrap();
        assert_eq!(back, x);
        let plain = serde_json::to_string(&Extrusion::default()).unwrap();
        assert!(!plain.contains("base"), "no base, no keys: {plain}");
        let old: Extrusion =
            serde_json::from_str(r#"{"field":"h","height":5.0,"factor":2.0,"face_culling":true,"lighting":false}"#).unwrap();
        assert_eq!((old.base_field, old.base), (None, 0.0));
        assert_eq!((old.field.as_deref(), old.height, old.factor, old.lighting), (Some("h"), 5.0, 2.0, false));
    }
}
