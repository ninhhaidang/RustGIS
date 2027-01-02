//! Edit tab: create and delete features, edit attributes and fields, of a layer or of a
//! standalone table (`"table"`).

use rustgis_data::error::ErrorCode;
use rustgis_data::loss::LossCode;
use rustgis_data::zone::{Unclear, Zone};
use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Shape, Value, ValueRef};
use serde_json::{Value as Json, json};

use super::{need_layer_or_table, ps};
use crate::notice_text::NoticeText;
use crate::{CmdResult, CommandSpec as C, OffTheWindow, Session};

pub fn commands() -> Vec<C> {
    let box_roles: &[crate::ParamRole] =
        &[crate::ParamRole { key: "box", role: crate::Role::Opaque }, crate::ParamRole { key: "attributes", role: crate::Role::Opaque }];
    vec![
        C::new("edit.previewShapeConversion", "Preview Shape Conversion", "Edit › Features", crate::shape_conversion::preview).inputs(crate::shape_conversion::preview_inputs)
            .scoped_read(crate::ScopedRead::Native)
            .read_ahead("Preview Shape Conversion", true, |s, p, _| Ok(crate::shape_conversion::ahead(s, p).into()))
            .roles(&[crate::ParamRole {key:"frame",role:crate::Role::Opaque}]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files)).view()
            .when(crate::cmd::design::need_editable).params(r#"{"layer"?:name|id,"row":number,"featureId"?:number,"kind":"circle|rotatedBox","request"?:number (preview correlation only),"image"?:GeoTIFF layer name|id,"frame"?:construction grid as edit.addBox.box.frame (otherwise the layer's own grid when it is held in a projected EPSG system, else Web Mercator; give {"epsg":3857} for Web Mercator)}"#),
        C::new("edit.applyShapeConversion", "Apply Shape Conversion", "Edit › Features", crate::shape_conversion::apply).inputs(crate::shape_conversion::apply_inputs)
            .roles(&[crate::ParamRole {key:"preview",role:crate::Role::Opaque}]).effects(crate::policy::Effects::NONE).atomic()
            .when(crate::shape_conversion::need_editing).params(r#"{"preview":result of edit.previewShapeConversion,"confirm":true}"#),
        C::new("edit.calculateGeometry", "Calculate Geometry", "Attribute Table", crate::geometry_calc::run).inputs(super::Inputs::single_layer).roles(&[]).effects(crate::policy::Effects::NONE)
            .scoped_read(crate::ScopedRead::Native)
            .read_ahead("Calculate Geometry", true, crate::geometry_calc::ahead)
            .when(super::design::need_editable)
            .params(r#"{"layer"?, "field": string (the exact name first; a name matching several fields only ignoring case is refused), "create": bool, "overwrite": bool, "property": string, "unit": string, "epsg"?: number (x/y with unit projected: the system they are given in; area, perimeter, length: measured planar in this projected system, a geographic one refused; left out: on the WGS 84 ellipsoid), "scope": "all"|"selected"}"#),
        C::new("edit.addPoint", "Create Point by Coordinates", "Edit › Features", add_point).inputs(point_inputs).roles(&[]).effects(crate::policy::Effects::NONE)
            .scoped_read(crate::ScopedRead::Surface)
            .read_ahead("Read Surface Elevation", true, super::reads::surface_ahead)
            .params(r#"{"x": number or degrees text, "y": number or degrees text, "crs"?: coordinate system|"map"|layer name (omitted: longitude/latitude, including degrees text), "layer"?: name|id (otherwise the active loaded point layer, or a new Points layer), "newLayer"?: bool (true: create a new Points layer regardless of selection; incompatible with layer), "name"?: text (requires a text field named name in an existing layer)}"#),
        C::new("edit.addFeature", "Create Feature", "Edit › Features", add_feature).inputs(super::design::new_feature_inputs).roles(&[]).effects(crate::policy::Effects::NONE)
            .table_edit("Add Row", add_feature)
            .scoped_read(crate::ScopedRead::Surface)
            .read_ahead("Read Surface Elevation", true, super::reads::surface_ahead)
            .when(super::design::need_editable_or_table)
            .params(r#"{"layer"?, "table"?: name|id (a standalone table: adds a row, without geometry or template), "geometry": GeoJSON geometry (lon/lat, the third number of a position its height; left out for a table), "attributes"?: {field: value}, "template"?: feature template}"#),
        C::new("edit.delete", "Delete", "Edit › Features", delete).roles(&[]).effects(crate::policy::Effects::NONE).key("Delete").when(super::design::need_editable_selection_or_graphics)
            .table_edit("Delete Rows", delete)
            .params(r#"{"table"?: name|id (a standalone table: deletes its "rows"; left out, every layer's selected features are deleted), "rows"?: [number|[first, last]] (with "table": the rows to delete, numbered from 0 as the read_features tool's _row; [first, last] is a run of rows, both deleted)}"#),
        C::new("edit.setValue", "Edit Attribute", "Attribute Table", set_value).inputs(target_inputs).roles(&[]).effects(crate::policy::Effects::NONE).atomic()
            .table_edit("Edit Attribute", set_value)
            .when(super::design::need_editable_or_table)
            .params(r#"{"layer"?, "table"?: name|id (a standalone table, instead of a layer), "row": number, "field": string (the exact name first; a name matching several fields only ignoring case is refused), "value": any, "classStyle"?: bool (a layer text field: ensure the applied class has a Unique Values colour rule, in the same undoable transaction)}"#),
        C::new("edit.addField", "Add Field", "Data › Data Design › Fields", add_field).inputs(target_inputs).roles(&[]).effects(crate::policy::Effects::NONE).atomic()
            .table_edit("Add Field", add_field)
            .when(need_layer_or_table)
            .params(r#"{"layer"?, "table"?: name|id (a standalone table, instead of a layer), "name": string, "type": "long"|"double"|"text"|"boolean"|"date"|"datetime"}"#),
        C::new("edit.deleteField", "Delete Field", "Attribute Table", delete_field).inputs(target_inputs).roles(&[]).effects(crate::policy::Effects::NONE)
            .table_edit("Delete Field", delete_field)
            .when(need_layer_or_table)
            .params(r#"{"layer"?, "table"?: name|id (a standalone table, instead of a layer), "field": string (the exact name first; a name matching several fields only ignoring case is refused)}"#),
        C::new("edit.fieldAlias", "Rename Column", "Attribute Table", field_alias).inputs(target_inputs).roles(&[]).effects(crate::policy::Effects::NONE)
            .when(need_layer_or_table)
            .params(r#"{"layer"?, "table"?: name|id (a standalone table, instead of a layer), "field": string (the exact name first; a name matching several fields only ignoring case is refused), "alias"?: string|null (the column's display name, at most 255 characters; the field keeps its name; empty, null or left out shows the name again)}"#),
        C::new("edit.fieldTimeZone", "Set Time Zone", "Attribute Table", field_time_zone).inputs(target_inputs).roles(&[]).effects(crate::policy::Effects::NONE)
            .scoped_read(crate::ScopedRead::Native)
            .read_ahead("Set Time Zone", true, |s, p, _| Ok(time_zone_ahead(s, p).into()))
            .when(need_layer_or_table)
            .params(r#"{"layer"?, "table"?: name|id (a standalone table, instead of a layer), "field": string (a date-time field; the exact name first; a name matching several fields only ignoring case is refused), "zone"?: string|null (the IANA time zone its date-times without one are in, such as "America/Chicago": read where they are compared with date-times that have one, on the time slider and when saved to PostGIS; the values stay as written; null, empty or left out takes them as UTC again)} → {field, zone, skipped (values clocks there skip, taken as the later moment), repeated (values they show twice, taken as the earlier one)}"#),
        C::new("edit.convertField", "Convert Field to Dates", "Attribute Table", convert_field).inputs(target_inputs).roles(&[]).effects(crate::policy::Effects::NONE)
            .table_edit("Convert Field", convert_field)
            .when(need_layer_or_table)
            .params(r#"{"layer"?, "table"?: name|id (a standalone table, instead of a layer), "field": string (the exact name first; a name matching several fields only ignoring case is refused), "type": "date"|"datetime", "format"?: "iso" (default)|strftime numeric pattern|"excel1900"|"excel1904"|"roc" (Taiwan's ROC calendar, seven digits YYYMMDD, year + 1911), "pivotYear"?: first year of the 100-year window for %y}"#),
        C::new("edit.calculateField", "Calculate Field", "Attribute Table", calculate_field).inputs(target_inputs).roles(&[]).effects(crate::policy::Effects::NONE)
            .table_edit("Calculate Field", calculate_field)
            .when(super::design::need_editable_or_table)
            .params(r#"{"layer"?, "table"?: name|id (a standalone table, instead of a layer), "rows"?: [number|[first, last]]|null (with "table": the rows to calculate, numbered from 0 as the read_features tool's _row; left out or null, every row), "field": string (the exact name first; a name matching several fields only ignoring case is refused), "expression": expression (fields, 'text', numbers, + - * / % ^ ||, functions: see the Expressions page)} → {rows: the number of rows calculated}"#),
        C::new("edit.addBox", "Add Rotated Box", "Edit › Features", crate::box_edit::add).inputs(crate::box_edit::new_box_inputs).roles(box_roles).effects(crate::policy::Effects::NONE)
            .scoped_read(crate::ScopedRead::Surface)
            .read_ahead("Read Surface Elevation", true, super::reads::surface_ahead)
            .when(crate::cmd::design::need_editable).params(r#"{"layer"?: name|id, "box": {"center":[x,y],"width":number,"height":number,"angle":clockwise degrees,"frame"?:{"epsg":number,"width":pixels,"height":pixels,"affine":[x0,xc,xr,y0,yc,yr]}},"attributes"?:{field:value},"template"?:string}"#),
        C::new("edit.updateBox", "Update Rotated Box", "Edit › Features", crate::box_edit::update).inputs(super::Inputs::single_layer).roles(&[crate::ParamRole { key: "box", role: crate::Role::Opaque }]).effects(crate::policy::Effects::NONE)
            .when(crate::cmd::design::need_editable).params(r#"{"layer"?:name|id,"row":number,"featureId"?:number,"box":as edit.addBox}"#),
        C::new("edit.deleteBox", "Delete Box", "Edit › Features", crate::box_edit::delete_box).inputs(super::Inputs::single_layer).roles(&[]).effects(crate::policy::Effects::NONE)
            .when(crate::cmd::design::need_editable).params(r#"{"layer"?:name|id,"row":number,"featureId"?:number}"#),
        C::new("edit.boxInfo", "Box Construction", "Edit › Features", crate::box_edit::info).inputs(super::Inputs::single_layer).roles(&[]).effects(crate::policy::Effects::NONE).view()
            .params(r#"{"layer"?:name|id,"row":number}"#),
        C::new("edit.addCircle", "Add Circle", "Edit › Features", crate::circle_edit::add).inputs(crate::circle_edit::new_circle_inputs).roles(&[crate::ParamRole { key: "circle", role: crate::Role::Opaque }, crate::ParamRole { key: "attributes", role: crate::Role::Opaque }]).effects(crate::policy::Effects::NONE)
            .scoped_read(crate::ScopedRead::Surface)
            .read_ahead("Read Surface Elevation", true, super::reads::surface_ahead)
            .when(crate::cmd::design::need_editable).params(r#"{"layer"?: name|id, "circle": {"center":[x,y],"radius":number,"tolerance"?:number (default 0.25 grid units),"frame"?:{"epsg":number,"width":pixels,"height":pixels,"affine":[x0,xc,xr,y0,yc,yr]}},"attributes"?:{field:value},"template"?:string}"#),
        C::new("edit.updateCircle", "Update Circle", "Edit › Features", crate::circle_edit::update).inputs(super::Inputs::single_layer).roles(&[crate::ParamRole { key: "circle", role: crate::Role::Opaque }]).effects(crate::policy::Effects::NONE)
            .when(crate::cmd::design::need_editable).params(r#"{"layer"?:name|id,"row":number,"featureId"?:number,"circle":as edit.addCircle}"#),
        C::new("edit.deleteCircle", "Delete Circle", "Edit › Features", crate::circle_edit::delete_circle).inputs(super::Inputs::single_layer).roles(&[]).effects(crate::policy::Effects::NONE)
            .when(crate::cmd::design::need_editable).params(r#"{"layer"?:name|id,"row":number,"featureId"?:number}"#),
        C::new("edit.circleInfo", "Circle Construction", "Edit › Features", crate::circle_edit::info).inputs(super::Inputs::single_layer).roles(&[]).effects(crate::policy::Effects::NONE).view()
            .params(r#"{"layer"?:name|id,"row":number}"#),
    ]
}

/// Matches the scalar layer branch of target; standalone tables have no layer default.
fn target_inputs(s: &super::InputContext<'_>, p: &Json) -> Result<super::Inputs, String> {
    if p.get("table").is_none_or(Json::is_null) {
        super::Inputs::single_layer(s, p)
    } else {
        if p.get("layer").is_some_and(|l| !l.is_null()) {
            return Err("give a layer or a standalone table (\"table\"), not both".into());
        }
        let id = s.project.tables.get(s.table_index(p)?).map(|t| t.id).ok_or("no such table")?;
        let mut inputs = super::Inputs::layers(std::iter::empty());
        inputs.tables.push(id);
        Ok(inputs)
    }
}

/// Whether this layer can receive a coordinate point without loading a streamed source.
pub fn accepts_coordinate_point(l: &rustgis_map::Layer) -> bool {
    !l.is_raster() && !l.graphics && !l.dataset.windowed && l.geometry_type() == GeometryType::Point
}

/// A loaded point layer can accept a single point without reading or materializing a source.
pub(crate) fn point_target(input: &impl super::InputSource, p: &Json) -> Result<Option<u32>, String> {
    let s = input.input_context();
    if p.get("newLayer").and_then(super::bool_value) == Some(true) {
        if p.get("layer").is_some_and(|v| !v.is_null()) {
            return Err("newLayer and layer cannot be combined".into());
        }
        return Ok(None);
    }
    let explicit = match p.get("layer") {
        None | Some(Json::Null) => false,
        Some(Json::String(_) | Json::Number(_)) => true,
        _ => return Err("layer must be a name or id".into()),
    };
    let id = if explicit { Some(s.layer_id(p)?) } else { s.active_layer };
    let usable = id.filter(|id| s.map().layer(*id).is_some_and(accepts_coordinate_point));
    if explicit && usable.is_none() {
        return Err("choose a loaded point layer".into());
    }
    Ok(usable)
}

/// Declare the actual target and the elevation surface, including for a new layer.
fn point_inputs(input: &super::InputContext<'_>, p: &Json) -> Result<super::Inputs, String> {
    let target = point_target(input, p)?;
    let mut inputs = super::Inputs::layers(target.and_then(|id| input.map().layer(id)).map(|l| (input.map(), l)));
    inputs.uses_default = p.get("newLayer").and_then(super::bool_value) != Some(true) && p.get("layer").is_none_or(Json::is_null);
    super::design::include_new_feature_surface(input, &mut inputs);
    // Match typed_place's resolution order: map, a layer name, then a literal system.
    // The planner already binds private selector state to the displayed approval.
    if let Some(name) = ps(p, "crs").map(str::trim) {
        if name.eq_ignore_ascii_case("map") {
            inputs.state = json!({"feature":inputs.state,"projection":input.map().projection});
        } else if let Some(layer) = input.map().layer_by_name(name) {
            let key = (input.map().instance_id(), layer.id);
            if !inputs.layers.contains(&key) {
                inputs.layers.push(key);
            }
            inputs.state = json!({"feature":inputs.state,"crs":super::navigate::layer_coordinates_system(layer).unwrap_or(rustgis_data::raster::Crs::LonLat)});
        }
    }
    Ok(inputs)
}

/// Creates a point through ordinary edit rules in one Undo step, including a fallback
/// layer. Like other feature creation, editing must be on. Runs inline like `edit.addFeature`;
/// snapping to stored places in a projected layer can search its existing features.
fn add_point(s: &mut Session, p: &Json) -> CmdResult {
    editing_on(s)?;
    // Keep this command's ingress to the documented X/Y pair; the shared parser also serves
    // commands accepting a combined position, which this form does not offer.
    if ["position", "lon", "lat"].iter().any(|key| p.get(key).is_some_and(|v| !v.is_null())) {
        return Err(ErrorCode::InvalidParameter.message("use x and y for a coordinate point"));
    }
    for key in ["x", "y"] {
        if p.get(key).is_none_or(Json::is_null) {
            return Err(super::required_parameter(p, key, &format!("{key} is required")));
        }
    }
    // Combined positions are rejected above; the X/Y path produces no approximation notice.
    let (at, _) = super::navigate::typed_place(s.map(), p, false)?;
    let target = if super::surface::coordinate_fallback(s) { None } else { point_target(s, p)? };
    let name = match p.get("name") {
        None | Some(Json::Null) => "",
        Some(Json::String(t)) => t.trim(),
        _ => return Err(ErrorCode::InvalidParameter.message("name must be text")),
    };
    let field = if let Some(id) = target {
        let l = s.map().layer(id).ok_or("no layer")?;
        l.dataset.fields.iter().find(|f| f.name.eq_ignore_ascii_case("name") && f.ty == FieldType::Text).map(|f| f.name.clone())
    } else {
        Some("name".into())
    };
    if !name.is_empty() && field.is_none() {
        return Err("this layer has no text field named name; leave Name blank or choose another point layer".into());
    }
    let create = |s: &mut Session| {
        let id = match target {
            Some(id) => id,
            None => {
                super::items::layer_template(s, &json!({"template":"points"}))?;
                s.active_layer.ok_or("the point layer was not created")?
            }
        };
        let mut attributes = serde_json::Map::new();
        if !name.is_empty()
            && let Some(field) = field
        {
            attributes.insert(field, json!(name));
        }
        let result = add_geometry(s, id, &json!({"attributes":attributes}), Geometry::Point(at))?;
        if target.is_none() {
            // The UI explains the fallback before submission; non-UI callers need it too.
            s.notify(
                if p.get("newLayer").and_then(super::bool_value) == Some(true) {
                    "Created a new Points layer"
                } else {
                    "Created a Points layer because no loaded point layer was selected"
                },
                false,
            );
        }
        Ok(json!({"layer":id,"row":result.get("row")}))
    };
    // Existing-layer refusals are rolled back by add_geometry without a row snapshot.
    // Fallback also restores the layer it created if a plugin handles the error.
    if target.is_none() { s.savepoint("Create Point by Coordinates", create) } else { create(s) }
}

/// The coordinate point as it will be stored, including the template layer's system.
pub(super) fn point_geometry(s: &Session, p: &Json) -> Result<(Option<u32>, rustgis_data::raster::Crs, Geometry), String> {
    let (at, _) = super::navigate::typed_place(s.map(), p, false)?;
    let target = point_target(s, p)?;
    if let Some(id) = target {
        return Ok((target, s.map().layer(id).ok_or("no layer")?.dataset.coord_crs(), stored_geometry(s, id, Geometry::Point(at))?));
    }
    let mut ds = rustgis_data::Dataset::new("Points", GeometryType::Point, Vec::new());
    if let Some(crs) = s.project.coordinate_system {
        ds.hold_as(crs, (crs != rustgis_data::raster::Crs::LonLat).then_some(crs))?;
    }
    let g = ds.edit_from_lonlat(Geometry::Point(at), &rustgis_data::HeldPlaces::default())?;
    Ok((None, ds.coord_crs(), g))
}

/// What an edit command changes: a layer, or a standalone table (by its position among the
/// project's tables).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    Layer(u32),
    Table(usize),
}

/// The layer (`"layer"`, or the active one) or standalone table (`"table"`) the parameters name.
/// Naming both is refused.
fn target(s: &Session, p: &Json) -> Result<Target, String> {
    if p.get("table").is_none_or(Json::is_null) {
        return s.layer_id(p).map(Target::Layer);
    }
    if p.get("layer").is_some_and(|l| !l.is_null()) {
        return Err("give a layer or a standalone table (\"table\"), not both".into());
    }
    // Native tasks invoke handlers inline, including through nested scripts. Refuse here,
    // before any row scan; tasks have no worker to supply progress and Cancel.
    #[cfg(not(target_arch = "wasm32"))]
    if s.task_running {
        return Err(
            "tasks cannot write standalone tables: run the table edit directly or in a separate script for progress and Cancel".into()
        );
    }
    s.table_index(p).map(Target::Table)
}

/// A synchronous edit's target. Native scoped callers and notebooks need an owned worker result,
/// which handlers land before reaching here; an unprepared call must never scan live rows.
fn write_target(s: &Session, p: &Json) -> Result<Target, String> {
    let target = target(s, p)?;
    #[cfg(not(target_arch = "wasm32"))]
    if matches!(target, Target::Table(_)) && (!s.policy_user() || s.notebook_running) {
        return Err("this caller must prepare the table edit on a worker; run it from the table view instead of synchronously".into());
    }
    Ok(target)
}

/// The data of `t`.
fn data(s: &Session, t: Target) -> Result<&Dataset, String> {
    match t {
        Target::Layer(id) => s.map().layer(id).map(|l| &l.dataset).ok_or_else(|| "no layer".to_string()),
        Target::Table(i) => s.project.tables.get(i).map(|t| &t.dataset).ok_or_else(|| "no such table".to_string()),
    }
}

/// The data of `t`, to edit.
fn data_mut(s: &mut Session, t: Target) -> Result<&mut Dataset, String> {
    match t {
        Target::Layer(id) => s.map_mut().layer_mut(id).map(|l| &mut l.dataset).ok_or_else(|| "no layer".to_string()),
        Target::Table(i) => s.project.tables.get_mut(i).map(|t| &mut t.dataset).ok_or_else(|| "no such table".to_string()),
    }
}

/// Field `name`'s index in the data of `t` ([`field_in`]).
fn field_of(s: &Session, t: Target, name: &str) -> Result<usize, String> {
    field_in(&data(s, t)?.fields, name)?
        .ok_or_else(|| rustgis_data::error::ErrorCode::FieldNotFound.message(format!("no field named '{name}'")))
}

/// The field a command that changes a field's values, or the field itself, names
/// ([`rustgis_data::find_field`]): an edit never lands on a field the caller didn't name (#1955).
/// What a layer keeps by a field's name is read otherwise ([`kept_field`]).
pub(crate) use rustgis_data::find_field as field_in;

/// The field `what`, kept by a field's name (design, a diagram, a size, a report…), will read for
/// `name`: the first field so named ignoring case ([`Dataset::field_index`]). Refused when the layer
/// has more than one field so named, even if one is named exactly so, since it would read the
/// first of them whichever was meant (#1955).
pub(crate) fn kept_field(ds: &Dataset, name: &str, what: &'static str) -> Result<Option<usize>, String> {
    if ds.has_case_twin(name) {
        let twins: Vec<String> = ds.fields.iter().filter(|f| f.name.eq_ignore_ascii_case(name)).map(|f| format!("'{}'", f.name)).collect();
        return Err(NoticeText::format(
            "'{name}' names {twins} ignoring case, and {what} reads its field by name ignoring case, so it would use the first: copy the first into a field of another name (Add Field, then Calculate Field) and delete it, or rename one in the source data",
            [("name", name.to_string().into()), ("twins", twins.join(" and ").into()), ("what", NoticeText::term(what))],
        )
        .english());
    }
    Ok(ds.field_index(name))
}

/// A table's rows change only while editing is on, as a layer's features do
/// ([`super::design::apply`]); its fields, as a layer's, change either way.
fn editing_on(s: &Session) -> Result<(), String> {
    if s.map().editing.settings.enabled {
        Ok(())
    } else {
        Err(rustgis_data::error::ErrorCode::EditingDisabled.message(crate::cmd::design::EDITING_DISABLED))
    }
}

/// `edit.addFeature`: a feature of the given geometry and attributes (else its template's
/// defaults) in a layer, selected and checked against the layer's design; or a row of a
/// standalone table ([`add_row`]), on the desktop table worker ([`table_ahead`]).
pub(crate) fn add_feature(s: &mut Session, p: &Json) -> CmdResult {
    if let Some(result) = land_table_edit(s, p, "edit.addFeature") {
        return result;
    }
    let id = match write_target(s, p)? {
        Target::Table(i) => return add_row(s, p, i),
        Target::Layer(id) => id,
    };
    let shape = shape_param(p)?;
    let done = add_shape(s, id, p, shape)?;
    say_extra_numbers(s, p.get("geometry"));
    Ok(done)
}

/// [`add_feature`] with `g` in layer `id`'s own coordinates, written as it is: for a shape made
/// in its own grid (a traverse, #2032 C2f-6).
pub(crate) fn add_feature_own(s: &mut Session, id: u32, p: &Json, g: Geometry) -> CmdResult {
    fits(s, id, &g)?;
    insert(s, id, p, Shape::flat(g))
}

/// Refuses `g` where layer `id` can't take it: of another kind, or too few vertices.
fn fits(s: &Session, id: u32, g: &Geometry) -> Result<(), String> {
    let want = s.map().layer(id).ok_or("no layer")?.geometry_type();
    if want != g.kind() && want != GeometryType::None {
        return Err(format!("{} can't go in a {} layer", g.kind().label(), want.label()));
    }
    validate(g)
}

/// Inserts an already validated construction through the same attributes, templates and rules.
pub(crate) fn add_geometry(s: &mut Session, id: u32, p: &Json, g: Geometry) -> CmdResult {
    add_shape(s, id, p, Shape::flat(g))
}

/// [`add_geometry`] of a shape with the heights of its vertices when it has them.
fn add_shape(s: &mut Session, id: u32, p: &Json, shape: Shape) -> CmdResult {
    // Its places are only put in the layer's coordinates, so each vertex keeps its height, given
    // above the ellipsoid of the layer's datum where the layer's are.
    let mut drops = rustgis_data::ZmDrops::default();
    let heights = s.map().layer(id).ok_or("no layer")?.dataset.heights_from_lonlat();
    let shape = heights.moved_by(shape, |g| stored_geometry(s, id, g), &mut drops)?;
    let done = insert(s, id, p, shape)?;
    say_zm_drops(s, &drops, "Create Feature");
    Ok(done)
}

/// Prospective geometry, without inserting or retaining the target's rows.
pub(crate) fn stored_geometry(s: &Session, id: u32, g: Geometry) -> Result<Geometry, String> {
    // A place snapped to a stored one stays as stored.
    let held = super::design::held_places(s, id, &[], &[&g]);
    fits(s, id, &g)?;
    // Given in longitude/latitude, written in the layer's own coordinates.
    s.map().layer(id).ok_or("no layer")?.dataset.edit_from_lonlat(g, &held)
}

/// Inserts `shape`, in layer `id`'s own coordinates, with a feature template's defaults and the given
/// attributes, as one edit.
fn insert(s: &mut Session, id: u32, p: &Json, shape: Shape) -> CmdResult {
    let points = if super::surface::needs_points(s) { vec![shape.geometry().label_point()] } else { Vec::new() };
    let samples = super::surface::sample(s, id, points)?;
    let l = s.map_mut().layer_mut(id).ok_or("no layer")?;
    // A feature template's defaults, then the given attributes.
    let template = match ps(p, "template") {
        Some(t) => {
            Some(l.design.templates.iter().find(|x| x.name.eq_ignore_ascii_case(t)).cloned().ok_or_else(|| format!("no template '{t}'"))?)
        }
        None => None,
    };
    let layer = l.dataset.name.clone();
    let defaults = template.as_ref().map_or(&[][..], |t| &t.defaults[..]);
    let (attrs, losses, left_out) = new_row(&l.dataset.fields, p, defaults)?;
    let row = l.dataset.features.len();
    let fields = l.dataset.fields.len();
    l.dataset.push(None, attrs);
    l.dataset.features.set_shape(row, Some(shape), &mut rustgis_data::ZmDrops::default());
    if let Err(error) = super::design::apply_sampled(s, id, vec![super::design::Change { before: None, row: Some(row) }], samples) {
        // Design only writes the new row, apart from appending an elevation column of nulls
        // to older rows. Remove both on refusal without retaining another full row vector.
        if let Some(l) = s.map_mut().layer_mut(id) {
            l.dataset.features.truncate_rows(row);
            for field in (fields..l.dataset.fields.len()).rev() {
                l.dataset.features.remove_column(field);
            }
            l.dataset.fields.truncate(fields);
        }
        return Err(error);
    }
    let l = s.map_mut().layer_mut(id).ok_or("no layer")?;
    l.touch_geometry();
    l.selection = vec![row];
    for (field, key) in losses {
        notify_loss(s, key, &layer, field, row);
    }
    notify_left_out(s, &layer, &left_out);
    Ok(json!({"row": row}))
}

/// `edit.addFeature` on standalone table `i`: a row of the given attributes, made only while
/// editing is on, as a feature is. A table has no geometry, nor templates (a layer's design).
fn add_row(s: &mut Session, p: &Json, i: usize) -> CmdResult {
    if p.get("geometry").is_some_and(|g| !g.is_null()) {
        return Err("a standalone table holds no geometry: leave out \"geometry\"".into());
    }
    if p.get("template").is_some_and(|t| !t.is_null()) {
        return Err("feature templates belong to layers: give a table's values as \"attributes\"".into());
    }
    editing_on(s)?;
    let t = data_mut(s, Target::Table(i))?;
    let (attrs, losses, left_out) = new_row(&t.fields, p, &[])?;
    t.push(None, attrs);
    let row = t.features.len().saturating_sub(1);
    let table = t.name.clone();
    for (field, key) in losses {
        notify_loss(s, key, &table, field, row);
    }
    notify_left_out(s, &table, &left_out);
    Ok(json!({"row": row}))
}

/// The given attributes a new row leaves out: those naming no field, and those naming a field
/// another attribute already gives ([`given_attributes`]).
#[derive(Default)]
struct LeftOut {
    no_field: Vec<String>,
    taken: Vec<String>,
}

/// Each field's value in `"attributes"`, by field. A key gives one field ([`field_in`]: the one
/// named exactly so, else the only field named so ignoring case; ambiguous keys are refused); the
/// keys named exactly go first, so `Name` fills `Name` even when `name` comes first. A key naming
/// no field, or a field another key gives, is left out and said ([`notify_left_out`]). Non-object
/// values other than null are refused before any row is inserted.
fn given_attributes<'a>(fields: &[Field], p: &'a Json) -> Result<(Vec<Option<&'a Json>>, LeftOut), String> {
    let mut given = vec![None; fields.len()];
    let mut left = LeftOut::default();
    let attributes = match p.get("attributes") {
        None | Some(Json::Null) => return Ok((given, left)),
        Some(Json::Object(attributes)) => attributes,
        Some(_) => return Err("attributes is an object of field names and values".into()),
    };
    let mut keys = Vec::with_capacity(attributes.len());
    for (k, v) in attributes {
        let i = field_in(fields, k).map_err(|e| format!("attributes: {e}"))?;
        let inexact = !i.and_then(|i| fields.get(i)).is_some_and(|f| f.name == *k);
        keys.push((inexact, k, v, i));
    }
    // Stable: the keys named exactly first, each kind in the order given.
    keys.sort_by_key(|(inexact, ..)| *inexact);
    for (_, k, v, i) in keys {
        match i.map(|i| given.get_mut(i)) {
            None => left.no_field.push(k.clone()),
            Some(Some(slot @ None)) => *slot = Some(v),
            Some(_) => left.taken.push(k.clone()),
        }
    }
    Ok((given, left))
}

/// Says, once per kind, which given attributes a new row in layer or table `name` left out.
fn notify_left_out(s: &mut Session, name: &str, left: &LeftOut) {
    for (keys, why) in [(&left.no_field, "naming no field"), (&left.taken, "naming a field another attribute already gives")] {
        if keys.is_empty() {
            continue;
        }
        let shown: Vec<String> = keys.iter().take(5).map(|k| format!("'{}'", k.chars().take(40).collect::<String>())).collect();
        let more = if keys.len() > 5 { format!(" and {} more", keys.len() - 5) } else { String::new() };
        let n = if keys.len() == 1 { "1 attribute".to_string() } else { format!("{} attributes", keys.len()) };
        s.notify(format!("{name}: the new row leaves out {n} {why}: {}{more}", shown.join(", ")), false);
    }
}

/// What writing a value took from it: a notice key ([`notify_loss`]) and the loss's code.
type CellLoss = (&'static str, LossCode);

/// What writing a row's values took from them, by field.
type Losses = Vec<(String, CellLoss)>;

/// A new row's values for `fields`: those given (`"attributes"`, [`given_attributes`]), else
/// `defaults` (a feature template's), each as its field holds it, with what that took from each
/// and the attributes left out. A value a field can't hold at all (`soon` in a date field) is
/// refused.
fn new_row(fields: &[Field], p: &Json, defaults: &[(String, Value)]) -> Result<(Vec<Value>, Losses, LeftOut), String> {
    let mut losses = Vec::new();
    let (given, left_out) = given_attributes(fields, p)?;
    let attrs = fields
        .iter()
        .zip(given)
        .map(|(f, given)| {
            let given = given.map(Value::from_json);
            let default = defaults.iter().find(|(k, _)| k.eq_ignore_ascii_case(&f.name)).map(|(_, v)| v.clone());
            let value = given.or(default).unwrap_or(Value::Null);
            if non_finite_input(&value, f.ty) {
                return Err(format!("field '{}' requires a finite number", f.name));
            }
            let coerced = coerce(value.clone(), f.ty);
            // A value a date field can't hold (`soon`, `20260305`) is refused, not stored as null.
            if f.ty.is_temporal() && coerced.is_null() && !value.asks_null() {
                return Err(format!("field '{}': '{value}' isn't a {} value", f.name, f.ty.label()));
            }
            if let Some(key) = numeric_loss(&value, &coerced, f.ty) {
                losses.push((f.name.clone(), key));
            }
            // A date-time (a native caller's template default) keeps only its day in a date field.
            if matches!(value, Value::DateTime(t) if f.ty == FieldType::Date && !t.is_date()) {
                losses.push((
                    f.name.clone(),
                    ("{layer}, field '{field}', row {row}: 1 attribute value kept only its day", LossCode::DroppedTime),
                ));
            }
            // A date (a native caller's template default) is no yes/no value: null, and said.
            if f.ty == FieldType::Boolean && coerced.is_null() && !value.asks_null() {
                losses.push((
                    f.name.clone(),
                    (
                        "{layer}, field '{field}', row {row}: 1 attribute value was written as null because it isn't a yes/no value",
                        LossCode::DroppedValue,
                    ),
                ));
            }
            Ok(coerced)
        })
        .collect::<Result<Vec<Value>, String>>()?;
    Ok((attrs, losses, left_out))
}

/// Says what writing a value of `field`, in row `row` of layer or table `name`, took from it.
fn notify_loss(s: &mut Session, (key, code): CellLoss, name: &str, field: String, row: usize) {
    s.notify_loss(
        code,
        crate::notice_text::NoticeText::format(
            key,
            [("layer", name.to_string().into()), ("field", field.into()), ("row", row.saturating_add(1).to_string().into())],
        ),
    );
}

/// The `geometry` parameter as a shape, with the heights its positions give: [`geometry_param`]
/// otherwise.
pub(crate) fn shape_param(p: &Json) -> Result<Shape, String> {
    let shape = p.get("geometry").map(rustgis_data::io::shape_from_geojson).transpose();
    if let Some(shape) = shape.map_err(|_| "not enough memory for the geometry's heights")?.flatten() {
        return Ok(shape);
    }
    geometry_param(p).map(Shape::flat)
}

/// The `geometry` parameter as a geometry in x and y. A GeometryCollection of more or fewer than one member
/// (at any depth) is refused as such, not as something that isn't GeoJSON.
pub(crate) fn geometry_param(p: &Json) -> Result<Geometry, String> {
    let given = p.get("geometry");
    if let Some(g) = given.and_then(rustgis_data::io::geometry_from_geojson) {
        return Ok(g);
    }
    let mut g = given;
    // Bounded by the JSON's own depth: each round goes one level in.
    while let Some(c) = g.filter(|g| g.get("type").and_then(Json::as_str) == Some("GeometryCollection")) {
        match c.get("geometries").and_then(Json::as_array).map(Vec::as_slice) {
            Some([only]) => g = Some(only),
            Some(_) => return Err("a GeometryCollection must hold exactly one geometry".into()),
            None => break,
        }
    }
    Err("geometry must be a GeoJSON geometry".into())
}

/// What an edit says of the Z or M values (heights or measures) in `given`, a GeoJSON geometry it
/// took: a line that cuts or reshapes is used in x and y (#726). Said once the edit is made.
pub(crate) const DROPPED_HEIGHTS: &str =
    "{n} vertex(es) of the geometry given had Z or M values (heights or measures), which were dropped: the edit uses its x and y only";

/// Says, as [`DROPPED_HEIGHTS`], how many positions of `given` had a height or measure, if any:
/// a notice the edit's rollback takes back with it (a script failing on a later line).
pub(crate) fn say_dropped_heights(s: &mut Session, given: Option<&Json>) {
    let n = given.map_or(0, rustgis_data::io::geojson_zm_positions);
    if n > 0 {
        s.notify_loss(LossCode::DroppedZm, NoticeText::format(DROPPED_HEIGHTS, [("n", n.to_string().into())]));
    }
}

/// Says how many positions of `given` had a number past the height, which GeoJSON gives no meaning,
/// or a height that isn't a number, and the edit left out.
pub(crate) fn say_extra_numbers(s: &mut Session, given: Option<&Json>) {
    let n = given.map_or(0, rustgis_data::io::geojson_extra_positions);
    if n > 0 {
        s.notify_loss(LossCode::DroppedZm, NoticeText::format(DROPPED_EXTRA, [("n", n.to_string().into())]));
    }
}

/// What an edit says of the numbers past the height in a geometry it was given.
const DROPPED_EXTRA: &str = "{n} vertex(es) of the geometry given had more numbers than x, y and a height, or a height that isn't a number, which were dropped: GeoJSON doesn't say what they are";

/// What `what` (an edit, by its name) says of the features whose Z or M values (heights or
/// measures) it dropped: it gave them a shape that isn't their own vertices moved (#726). The
/// words of [`rustgis_data::ZmDrops::note`], which work off the session says them with.
pub(crate) const DROPPED_FEATURE_HEIGHTS: &str = "{what}: {n} feature(s) had Z or M values (heights or measures), which were dropped";

/// Says, as [`DROPPED_FEATURE_HEIGHTS`], how many features `drops` counted, if any: a notice the
/// edit's rollback takes back with it.
pub(crate) fn say_zm_drops(s: &mut Session, drops: &rustgis_data::ZmDrops, what: &'static str) {
    if drops.rows() > 0 {
        s.notify_loss(
            LossCode::DroppedZm,
            NoticeText::format(DROPPED_FEATURE_HEIGHTS, [("what", NoticeText::term(what)), ("n", drops.rows().to_string().into())]),
        );
    }
}

/// Rejects empty or degenerate geometry, which would break extents, labels and rendering.
pub(crate) fn validate(g: &Geometry) -> Result<(), String> {
    match g {
        Geometry::Point(_) => Ok(()),
        Geometry::MultiPoint(v) if v.is_empty() => Err("a multipoint needs at least one point".into()),
        Geometry::MultiPoint(_) => Ok(()),
        Geometry::Line(parts) if parts.is_empty() || parts.iter().any(|p| p.len() < 2) => Err("a line needs at least two points".into()),
        Geometry::Line(_) => Ok(()),
        Geometry::Polygon(polys) if polys.is_empty() || polys.iter().any(|rings| rings.is_empty() || rings.iter().any(|r| r.len() < 4)) => {
            Err("a polygon needs at least three points".into())
        }
        Geometry::Polygon(_) => Ok(()),
    }
}

/// `v` as a value of a `ty` field. A date-time into a date field is the day it shows. A number
/// goes into a number field as it is, not through the text it shows (which rounds a decimal to six
/// places); a decimal, or text written as one, into a
/// whole-number field loses its fraction (toward zero); a whole number past 2^53 into a decimal
/// field is the nearest decimal. Not a number, and an infinity in a whole-number field, are null.
/// A decimal goes into a text field in full, as a file writes it. Other values go through their
/// text, and what the field can't hold is null. A number past the 64-bit range is held at the range's end, as it was; [`coerce_cut`], for
/// callers that say what was cut, makes it null instead.
pub(crate) fn coerce(v: Value, ty: FieldType) -> Value {
    match convert(v, ty) {
        (_, Cut::Range, Some(f)) => Value::Int(f as i64),
        (v, _, _) => v,
    }
}

/// What [`coerce_cut`] took from a number to put it in a whole-number field, or from a date-time
/// to put it in a date field.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Cut {
    /// Nothing.
    None,
    /// Its fraction: 2.7 is 2, −2.7 is −2.
    Fraction,
    /// All of it: a number past the 64-bit range is null.
    Range,
    /// All of it: not a number (NaN), or a word read as one, is null.
    NotANumber,
    /// All of it: an infinity, given as a number or as text ("inf"), is null in a field that
    /// holds only finite numbers.
    NotFinite,
    /// A date-time's time of day or zone: a date field keeps its day.
    Time,
    /// Digits past those a decimal holds: a whole number past 2^53 in a decimal field, or text
    /// with more significant digits than the decimal it is read through
    /// ([`Value::rounds_as_double`], [`double_holds`](rustgis_data::io::double_holds)).
    Rounded,
}

/// How many of a field's results [`coerce_cut`] cut, of each kind, for one notice per kind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Cuts {
    fractions: usize,
    past: usize,
    not_numbers: usize,
    not_finite: usize,
    times: usize,
    rounded: usize,
}

impl Cuts {
    pub(crate) fn add(&mut self, cut: Cut) {
        match cut {
            Cut::None => {}
            Cut::Fraction => self.fractions += 1,
            Cut::Range => self.past += 1,
            Cut::NotANumber => self.not_numbers += 1,
            Cut::NotFinite => self.not_finite += 1,
            Cut::Time => self.times += 1,
            Cut::Rounded => self.rounded += 1,
        }
    }

    /// The notices for what writing the whole-number or date field `field` cut, each starting with `by`
    /// (the command or rule that wrote it). Empty when nothing was cut.
    #[cfg(test)]
    pub(crate) fn notices(&self, by: &str, field: &str) -> Vec<String> {
        self.classified(by, field).into_iter().map(|(_, text)| text).collect()
    }

    /// Pairs each coercion message with its cause at the point the loss is counted.
    pub(crate) fn classified(&self, by: &str, field: &str) -> Vec<(LossCode, String)> {
        let results = |n: usize| if n == 1 { "1 result".to_string() } else { format!("{n} results") };
        let mut out = Vec::new();
        if self.fractions > 0 {
            let their = if self.fractions == 1 { "its" } else { "their" };
            out.push((
                LossCode::ChangedTruncated,
                format!("{by}: '{field}' holds whole numbers, so {} lost {their} fraction", results(self.fractions)),
            ));
        }
        if self.past > 0 {
            out.push((LossCode::DroppedValue, format!("{by}: '{field}' is null for {} past the 64-bit integer range", results(self.past))));
        }
        if self.not_numbers > 0 {
            let are = if self.not_numbers == 1 { "isn't a number" } else { "aren't numbers" };
            out.push((LossCode::DroppedValue, format!("{by}: '{field}' is null for {} that {are}", results(self.not_numbers))));
        }
        if self.not_finite > 0 {
            let are = if self.not_finite == 1 { "isn't a finite number" } else { "aren't finite numbers" };
            out.push((LossCode::DroppedValue, format!("{by}: '{field}' is null for {} that {are}", results(self.not_finite))));
        }
        if self.times > 0 {
            let their = if self.times == 1 { "its" } else { "their" };
            out.push((LossCode::DroppedTime, format!("{by}: '{field}' holds dates, so {} kept only {their} day", results(self.times))));
        }
        if self.rounded > 0 {
            let were = if self.rounded == 1 { "was" } else { "were" };
            out.push((LossCode::ChangedRounded, format!("{by}: {} {were} rounded to the digits '{field}' holds", results(self.rounded))));
        }
        out
    }
}

/// The rows a notice lists by number, at most.
const LISTED_ROWS: usize = 3;

/// What writing a calculation's results into one field lost, for its notices: what the field cut
/// ([`Cuts`]), results it can't hold (text that isn't a number or a date), and nulls an
/// expression's error gave (a division by zero), by kind with the first rows of each.
#[derive(Clone, Debug, Default)]
pub(crate) struct WriteLosses {
    cuts: Cuts,
    unread: usize,
    /// Each kind of error met, in the order met: how many rows, and the first [`LISTED_ROWS`].
    errors: Vec<(rustgis_data::query::Fault, usize, Vec<usize>)>,
    /// Rows without a cell for the field, whose result was left out: how many, and the first
    /// [`LISTED_ROWS`].
    unwritten: (usize, Vec<usize>),
    /// Each row and kind of loss counted, for an edit that may write a row more than once
    /// ([`once_per_row`]); none where each row is written once (Calculate Field), so nothing
    /// grows with the rows.
    ///
    /// [`once_per_row`]: WriteLosses::once_per_row
    counted: Option<std::collections::HashSet<(usize, Loss)>>,
}

/// A kind of loss [`WriteLosses`] counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Loss {
    Cut(Cut),
    Unread,
    Error(rustgis_data::query::Fault),
    /// The row has no cell for the field.
    Unwritten,
}

impl Loss {
    /// The loss as a preview names it; `None` for a cut that took nothing, and for a row with no
    /// cell for the field ([`Loss::Unwritten`]): the run says that one
    /// (`LossCode::DroppedCalculationResult`), the preview doesn't.
    fn previewed(self) -> Option<PreviewLoss> {
        Some(match self {
            Loss::Cut(Cut::None) => return None,
            Loss::Cut(Cut::Fraction) => PreviewLoss::Fraction,
            Loss::Cut(Cut::Range) => PreviewLoss::Range,
            Loss::Cut(Cut::NotANumber) => PreviewLoss::NotANumber,
            Loss::Cut(Cut::NotFinite) => PreviewLoss::NotFinite,
            Loss::Cut(Cut::Time) => PreviewLoss::Time,
            Loss::Cut(Cut::Rounded) => PreviewLoss::Rounded,
            Loss::Unread => PreviewLoss::Unheld,
            Loss::Error(fault) => PreviewLoss::Error(fault),
            Loss::Unwritten => return None,
        })
    }
}

/// What writing a row's result into its field loses, as a Calculate Field preview says it. A row
/// with no cell for the field isn't previewed as a loss, though the run says its result is left
/// out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewLoss {
    /// A whole-number field drops the fraction.
    Fraction,
    /// A number past the 64-bit integer range is null.
    Range,
    /// Not a number (NaN), or a word read as one, is null.
    NotANumber,
    /// An infinity is null.
    NotFinite,
    /// A date field keeps a date-time's day.
    Time,
    /// Digits past those the field holds are rounded.
    Rounded,
    /// A result the field can't hold (text that isn't a number or a date) is null.
    Unheld,
    /// The expression's error made it null.
    Error(rustgis_data::query::Fault),
}

/// A result as a field holds it, with what holding it lost.
struct Held {
    value: Value,
    /// What the coercion to the field's type took.
    cut: Option<Loss>,
    /// The error that made it null or, for a null nobody asked for, the value not read.
    other: Option<Loss>,
}

/// A result and the error that made it null, if one did, as a `ty` field holds it.
fn held((v, fault): (Value, Option<rustgis_data::query::Fault>), ty: FieldType) -> Held {
    let asked_null = v.asks_null();
    let (value, cut) = coerce_cut(v, ty);
    let other = match fault.filter(|_| value.is_null()) {
        Some(fault) => Some(Loss::Error(fault)),
        None => (!asked_null && value.is_null() && cut == Cut::None).then_some(Loss::Unread),
    };
    Held { value, cut: (cut != Cut::None).then_some(Loss::Cut(cut)), other }
}

impl WriteLosses {
    /// A tally for an edit that may write the same row more than once, counting each kind of
    /// loss once per row: a later write that loses something else is still counted.
    pub(crate) fn once_per_row() -> WriteLosses {
        WriteLosses { counted: Some(Default::default()), ..Default::default() }
    }

    /// Whether `row`'s `loss` is yet to be counted, marking it counted.
    fn first(&mut self, row: usize, loss: Loss) -> bool {
        self.counted.as_mut().is_none_or(|c| c.insert((row, loss)))
    }

    /// Row `row`'s result and the error that made it null, if one did, as a `ty` field holds it,
    /// counting what that lost.
    pub(crate) fn write(&mut self, row: usize, result: (Value, Option<rustgis_data::query::Fault>), ty: FieldType) -> Value {
        let Held { value, cut, other } = held(result, ty);
        for loss in [cut, other].into_iter().flatten() {
            if !self.first(row, loss) {
                continue;
            }
            match loss {
                Loss::Cut(cut) => self.cuts.add(cut),
                Loss::Unread => self.unread += 1,
                Loss::Error(fault) => match self.errors.iter_mut().find(|(f, ..)| *f == fault) {
                    Some((_, n, rows)) => {
                        *n += 1;
                        if rows.len() < LISTED_ROWS {
                            rows.push(row);
                        }
                    }
                    None => self.errors.push((fault, 1, vec![row])),
                },
                Loss::Unwritten => {}
            }
        }
        value
    }

    /// Counts row `row`'s result as left out: the row has no cell for the field.
    pub(crate) fn unwritten(&mut self, row: usize) {
        if !self.first(row, Loss::Unwritten) {
            return;
        }
        self.unwritten.0 += 1;
        if self.unwritten.1.len() < LISTED_ROWS {
            self.unwritten.1.push(row);
        }
    }

    /// What a tally of one row's write says, as a preview names it, in the order [`held`] gives
    /// them: the error that made it null, a result the field couldn't hold, then what a cut took.
    /// `None` for a clean write.
    pub(crate) fn previewed(&self) -> Option<PreviewLoss> {
        let cuts = &self.cuts;
        if let Some((fault, ..)) = self.errors.first() {
            return Some(PreviewLoss::Error(*fault));
        }
        [
            (self.unread, PreviewLoss::Unheld),
            (cuts.fractions, PreviewLoss::Fraction),
            (cuts.past, PreviewLoss::Range),
            (cuts.not_numbers, PreviewLoss::NotANumber),
            (cuts.not_finite, PreviewLoss::NotFinite),
            (cuts.times, PreviewLoss::Time),
            (cuts.rounded, PreviewLoss::Rounded),
        ]
        .into_iter()
        .find_map(|(n, loss)| (n > 0).then_some(loss))
    }

    /// The notices for what writing `field`, of type `ty`, lost, each starting with `by` (the
    /// command or rule that wrote it). Rows are numbered from 1, as `@row_number` numbers them.
    /// The error notices are templates a translated interface shows in its language.
    pub(crate) fn notices(&self, by: NoticeText, field: &str, ty: FieldType) -> Vec<(LossCode, NoticeText)> {
        let rows = |n: usize| if n == 1 { "1 row".to_string() } else { format!("{n} rows") };
        let english = by.english();
        let mut out: Vec<_> = self.cuts.classified(&english, field).into_iter().map(|(code, text)| (code, text.into())).collect();
        if self.unread > 0 {
            out.push((
                LossCode::DroppedValue,
                format!("{english}: '{field}' is null in {}, whose result isn't a {} value", rows(self.unread), ty.label()).into(),
            ));
        }
        let (n, listed) = &self.unwritten;
        if *n > 0 {
            let numbers: Vec<String> = listed.iter().map(|r| r.saturating_add(1).to_string()).collect();
            let key = match (*n, *n > listed.len()) {
                (1, _) => "{by}: 1 row has no value for '{field}', so the result was left out there (row {rows})",
                (_, false) => "{by}: {count} rows have no value for '{field}', so the result was left out there (rows {rows})",
                (_, true) => "{by}: {count} rows have no value for '{field}', so the result was left out there (rows {rows}…)",
            };
            out.push((
                LossCode::DroppedCalculationResult,
                NoticeText::format(
                    key,
                    [
                        ("by", by.clone()),
                        ("field", field.to_string().into()),
                        ("count", n.to_string().into()),
                        ("rows", numbers.join(", ").into()),
                    ],
                ),
            ));
        }
        for (fault, n, listed) in &self.errors {
            let numbers: Vec<String> = listed.iter().map(|r| r.saturating_add(1).to_string()).collect();
            let key = match (*n, *n > listed.len()) {
                (1, _) => "{by}: '{field}' is null in 1 row because of {cause} (row {rows})",
                (_, false) => "{by}: '{field}' is null in {count} rows because of {cause} (rows {rows})",
                (_, true) => "{by}: '{field}' is null in {count} rows because of {cause} (rows {rows}…)",
            };
            out.push((
                LossCode::DroppedCalculationResult,
                NoticeText::format(
                    key,
                    [
                        ("by", by.clone()),
                        ("field", field.to_string().into()),
                        ("count", n.to_string().into()),
                        ("cause", NoticeText::term(fault.describe())),
                        ("rows", numbers.join(", ").into()),
                    ],
                ),
            ));
        }
        out
    }
}

/// [`coerce`], with a number past the 64-bit range null, and what it took from a number to put it
/// in a whole-number field.
pub(crate) fn coerce_cut(v: Value, ty: FieldType) -> (Value, Cut) {
    if ty == FieldType::Double && non_finite_input(&v, ty) {
        return (Value::Null, if infinite(&v) { Cut::NotFinite } else { Cut::NotANumber });
    }
    let (v, cut, _) = convert(v, ty);
    (v, cut)
}

/// Text and native numbers that cannot be retained as numeric field values.
/// Ordinary invalid words keep the existing parser's behavior; non-finite numbers are explicit.
pub(crate) fn non_finite_input(value: &Value, ty: FieldType) -> bool {
    ty.is_numeric()
        && match value {
            Value::Float(f) => !f.is_finite(),
            Value::Text(text) => text.trim().parse::<f64>().is_ok_and(|f| !f.is_finite()),
            _ => false,
        }
}

/// A value set once for a field and used again (a template's or subtype's default, a domain's
/// code, a contingent combination) as a `ty` field holds it, refused when holding it would lose
/// any of it: one that isn't finite or isn't a value of the field's type, or that the field would
/// cut, clamp or round. It is checked when it is set, as no later edit could say what was lost.
pub(crate) fn held_default(field: &str, value: &Value, ty: FieldType) -> Result<Value, String> {
    if non_finite_input(value, ty) {
        return Err(format!("field '{field}' requires a finite number"));
    }
    let coerced = coerce(value.clone(), ty);
    // Named as given, not as shown (which rounds a decimal to six places).
    let given = value.to_file_text();
    if coerced.is_null() && !value.asks_null() {
        return Err(format!("field '{field}': '{given}' isn't a {} value", ty.label()));
    }
    if numeric_loss(value, &coerced, ty).is_some() || matches!(value, Value::DateTime(t) if ty == FieldType::Date && !t.is_date()) {
        return Err(format!("field '{field}': a {} field can't hold '{given}' as given", ty.label()));
    }
    Ok(coerced)
}

/// Whether a number, or a number written as text, is an infinity (not NaN).
fn infinite(value: &Value) -> bool {
    match value {
        Value::Float(f) => f.is_infinite(),
        Value::Text(text) => text.trim().parse::<f64>().is_ok_and(f64::is_infinite),
        _ => false,
    }
}

/// [`coerce_cut`], and for a number past the range the decimal it was read as.
fn convert(v: Value, ty: FieldType) -> (Value, Cut, Option<f64>) {
    match (v, ty) {
        (Value::Null, _) => (Value::Null, Cut::None, None),
        (Value::Int(i), FieldType::Integer) => (Value::Int(i), Cut::None, None),
        (Value::Float(f), FieldType::Integer) if f.is_infinite() => (Value::Null, Cut::NotFinite, None),
        (Value::Float(f), FieldType::Integer) => whole(f),
        (Value::Float(f), FieldType::Double) => (Value::Float(f), Cut::None, None),
        (Value::Int(i), FieldType::Double) => {
            (Value::Float(i as f64), if Value::Int(i).rounds_as_double() { Cut::Rounded } else { Cut::None }, None)
        }
        // A date-time into a date field is the day it shows, and said so when it had a time or zone.
        (Value::DateTime(t), FieldType::Date) => (Value::Date(t.date()), if t.is_date() { Cut::None } else { Cut::Time }, None),
        // A date is no number or yes/no: null (and said by the caller), not read as false.
        (Value::Date(_) | Value::DateTime(_), FieldType::Integer | FieldType::Double | FieldType::Boolean) => {
            (Value::Null, Cut::None, None)
        }
        // Text written as a whole number, or as a decimal without an exponent, is read from its
        // digits; any other number written as text, as a decimal.
        (Value::Text(t), FieldType::Integer) => match t.trim().parse::<i64>() {
            Ok(i) => (Value::Int(i), Cut::None, None),
            Err(_) => match (decimal_text(t.trim()), t.trim().parse::<f64>()) {
                (Some((v, cut)), Ok(f)) => (v, cut, Some(f)),
                // A fraction the decimal rounded away (`2.0000000000000000001e0`) is still one, and
                // digits past those it holds (`9007199254740993e0`) are rounded.
                (None, Ok(f)) if f.is_finite() || t.bytes().any(|b| b.is_ascii_digit()) => match whole(f) {
                    (v @ Value::Int(_), Cut::None, x) if Value::text_has_fraction(&t) => (v, Cut::Fraction, x),
                    (v @ Value::Int(_), Cut::None, x) if !rustgis_data::io::double_holds(t.trim()) => (v, Cut::Rounded, x),
                    held => held,
                },
                // A word the decimal reader takes ("inf", "NaN") isn't a number written as text:
                // null, and said so, as not a number.
                (None, Ok(f)) if f.is_infinite() => (Value::Null, Cut::NotFinite, None),
                (None, Ok(_)) => (Value::Null, Cut::NotANumber, None),
                _ => (Value::parse(&t, ty), Cut::None, None),
            },
        },
        // A decimal goes into a text field in full, not as the six places it's shown to.
        (Value::Float(f), FieldType::Text) if f.is_finite() => (Value::Text(Value::Float(f).to_file_text()), Cut::None, None),
        // A whole number is yes when it isn't 0, as a shapefile writes it.
        (Value::Int(i), FieldType::Boolean) => (Value::Bool(i != 0), Cut::None, None),
        (Value::Float(f), FieldType::Boolean) if f.fract() == 0.0 => (Value::Bool(f != 0.0), Cut::None, None),
        // A fraction is no yes/no value: null, not the text it's shown as (`0.0000001` shows `0`).
        (Value::Float(_), FieldType::Boolean) => (Value::Null, Cut::None, None),
        (Value::Text(t), FieldType::Double) => match Value::parse_source(&t, ty) {
            v @ Value::Float(_) if Value::Text(t).rounds_as_double() => (v, Cut::Rounded, None),
            v => (v, Cut::None, None),
        },
        // Uncounted coercion retains source numbers until output can explain any loss.
        (Value::Text(t), _) => (Value::parse_source(&t, ty), Cut::None, None),
        (other, _) => (Value::parse(&other.to_string(), ty), Cut::None, None),
    }
}

/// A decimal as a whole number, toward zero, and what that took: null past the 64-bit range.
fn whole(f: f64) -> (Value, Cut, Option<f64>) {
    // 2^63: i64::MIN is exactly a decimal; i64::MAX rounds up to 2^63, which is past the range.
    const TWO_63: f64 = 9_223_372_036_854_775_808.0;
    // Not a number is no whole number, nor one past the range: null, and said so.
    if f.is_nan() {
        return (Value::Null, Cut::NotANumber, None);
    }
    let t = f.trunc();
    if !(-TWO_63..TWO_63).contains(&t) {
        return (Value::Null, Cut::Range, Some(f));
    }
    (Value::Int(t as i64), if t == f { Cut::None } else { Cut::Fraction }, None)
}

/// Text written as a whole number or as a decimal without an exponent ("-12.50", ".5"), as a
/// whole number toward zero read from its digits, exactly up to the 64-bit range's ends, and what
/// that took. None for other text. A whole number just past i64::MIN is past the range here, where
/// read as a decimal it would round to -2^63, which is i64::MIN.
fn decimal_text(t: &str) -> Option<(Value, Cut)> {
    let (int, frac) = t.split_once('.').unwrap_or((t, ""));
    let digits = int.strip_prefix(['-', '+']).unwrap_or(int);
    if !digits.bytes().all(|b| b.is_ascii_digit()) || !frac.bytes().all(|b| b.is_ascii_digit()) || digits.len() + frac.len() == 0 {
        return None;
    }
    let cut = if frac.bytes().any(|b| b != b'0') { Cut::Fraction } else { Cut::None };
    // "-.5" and ".5" are 0 and a fraction; the sign stays with the digits for i64::MIN.
    let whole = if digits.is_empty() { Ok(0) } else { int.parse::<i64>() };
    Some(match whole {
        Ok(i) => (Value::Int(i), cut),
        Err(_) => (Value::Null, Cut::Range),
    })
}

fn delete(s: &mut Session, p: &Json) -> CmdResult {
    // Only a call naming a table takes a prepared table result: a layer's Delete never lands one
    // waiting for the table's own.
    if p.get("table").is_some_and(|t| !t.is_null()) {
        if let Some(result) = land_table_edit(s, p, "edit.delete") {
            return result;
        }
        return delete_rows(s, p);
    }
    if p.get("rows").is_some_and(|r| !r.is_null()) {
        return Err("rows are deleted from a standalone table (\"table\"); a layer's selected features are deleted without rows".into());
    }
    // Graphics are annotations: with editing off only they are deleted, and only where they have no
    // design for [`super::design::apply`] to enforce. Anything else selected still needs editing:
    // the command's conditions say so first, and this refuses the same way for a caller that
    // reaches `delete` without them.
    let editing = s.map().editing.settings.enabled;
    if !editing && s.map().layers.iter().any(|l| !l.selection.is_empty() && !super::design::deletes_without_editing(l)) {
        return Err(rustgis_data::error::ErrorCode::EditingDisabled.message(crate::cmd::design::EDITING_DISABLED));
    }
    let mut n = 0;
    let mut removed: Vec<(u32, Vec<super::design::Change>)> = Vec::new();
    for l in &mut s.map_mut().layers {
        if l.selection.is_empty() {
            continue;
        }
        let mut sel = std::mem::take(&mut l.selection);
        sel.sort_unstable();
        sel.dedup();
        // In one pass over the layer; the changes in reverse row order, as removing each in turn.
        sel.reverse();
        let changes: Vec<_> = l
            .dataset
            .features
            .remove_rows(&sel)
            .into_iter()
            .map(|before| super::design::Change { before: Some(before), row: None })
            .collect();
        n += changes.len();
        l.touch_geometry();
        removed.push((l.id, changes));
    }
    for (id, changes) in removed {
        if editing {
            super::design::apply(s, id, changes)?;
        }
    }
    s.notify(format!("Deleted {n} features"), false);
    Ok(json!({"deleted": n}))
}

/// Bounds temporary storage for disjoint row ranges and their queued parameter copies.
pub fn table_delete_run_limit() -> usize {
    // Allow for several JSON parameter copies and two worker range lists.
    rustgis_data::memory::planned(8 << 20, 16 << 20, 1) / 512
}

/// Rows and `[first, last]` runs as merged ascending runs, every row and run checked against a
/// table of `len` rows first: one wrong refuses the whole call with `unchanged`.
fn row_runs(rows: &[Json], len: usize, unchanged: &str) -> Result<Vec<(usize, usize)>, String> {
    let row_at = |v: &Json| -> Result<usize, String> {
        let r = v.as_u64().ok_or_else(|| format!("{v} isn't a row number: give whole numbers from 0; {unchanged}"))?;
        usize::try_from(r)
            .ok()
            .filter(|&r| r < len)
            .ok_or_else(|| format!("the table has no row {v} (it has {len}, numbered from 0); {unchanged}"))
    };
    // Every row and run checked before any is marked: one wrong refuses the whole call.
    let mut runs = Vec::with_capacity(rows.len());
    for row in rows {
        let run = match row {
            Json::Array(pair) => match pair.as_slice() {
                [first, last] => (row_at(first)?, row_at(last)?),
                _ => return Err(format!("{row} isn't a run of rows: give [first, last]; {unchanged}")),
            },
            one => {
                let r = row_at(one)?;
                (r, r)
            }
        };
        if run.0 > run.1 {
            return Err(format!("{row} runs backwards: give [first, last] with first ≤ last; {unchanged}"));
        }
        runs.push(run);
    }
    // Runs that overlap or touch are merged first, so marking writes each row at most once
    // however many times the call names it (a run repeated a hundred thousand times is one).
    runs.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(runs.len());
    for (first, last) in runs {
        match merged.last_mut() {
            Some(prev) if first <= prev.1.saturating_add(1) => prev.1 = prev.1.max(last),
            _ => merged.push((first, last)),
        }
    }
    Ok(merged)
}

fn delete_runs(rows: &[Json], len: usize) -> Result<Vec<(usize, usize)>, String> {
    row_runs(rows, len, "nothing was deleted")
}

/// A table's selected rows once the rows in `runs` (merged, ascending, both ends deleted) are gone:
/// the selected rows that stay are renumbered to where they now are, and a selected row that was
/// deleted leaves the selection, so it never points at another row.
fn follow_deleted_rows(selection: &mut Vec<usize>, runs: &[(usize, usize)]) {
    // The selection is ascending, so each run is passed once, with the count of rows gone so far.
    let (mut next, mut gone) = (0usize, 0usize);
    selection.retain_mut(|row| {
        while let Some(&(first, last)) = runs.get(next) {
            if last >= *row {
                break;
            }
            gone += last - first + 1;
            next += 1;
        }
        if runs.get(next).is_some_and(|&(first, _)| first <= *row) {
            return false;
        }
        *row -= gone;
        true
    });
}

/// `edit.delete` with `"table"`: deletes the `"rows"` of a standalone table, while editing is on.
/// A table's selection is the attribute table's own, so the rows to delete come with the call.
/// A row is a number, or a run of rows `[first, last]` (both deleted), so that a large selection
/// (every row of a table) is sent as one run. A row named twice is deleted once; a row the table
/// doesn't have, or a run backwards, refuses the whole call, and nothing is deleted. Runs on the
/// desktop table worker ([`table_ahead`]): the rows named are marked in a byte a row, counted with
/// progress and Cancel, then removed in one pass that can't be interrupted.
fn delete_rows(s: &mut Session, p: &Json) -> CmdResult {
    let t = write_target(s, p)?;
    let Target::Table(ti) = t else { return Err("rows are deleted from a standalone table (\"table\")".into()) };
    editing_on(s)?;
    let rows = match p.get("rows") {
        None | Some(Json::Null) => return Err("rows is required: the row numbers to delete, such as [0, 3] or [[0, 9]]".into()),
        Some(Json::Array(rows)) => rows,
        Some(other) => return Err(format!("rows is a list of row numbers and [first, last] runs, such as [0, 3, [5, 9]], not {other}")),
    };
    if rows.len() > table_delete_run_limit() {
        return Err("too many separate row ranges: delete in smaller groups; nothing was deleted".into());
    }
    let ds = data_mut(s, t)?;
    let len = ds.features.len();
    let merged = delete_runs(rows, len)?;
    let mut keep = vec![true; len];
    for &(first, last) in &merged {
        if let Some(marked) = keep.get_mut(first..=last) {
            marked.fill(false);
        }
    }
    rustgis_data::progress::begin(len);
    let mut n = 0usize;
    for k in &keep {
        rustgis_data::progress::step(1).map_err(|e| e.to_string())?;
        n += usize::from(!*k);
    }
    if n > 0 {
        let mut kept = keep.into_iter();
        ds.features.retain_rows(|_| kept.next().unwrap_or(true));
        if let Some(table) = s.project.tables.get_mut(ti) {
            follow_deleted_rows(&mut table.selection, &merged);
        }
    }
    // Nothing named, nothing said.
    match n {
        0 => {}
        1 => s.notify("Deleted 1 row".to_string(), false),
        n => s.notify(format!("Deleted {n} rows"), false),
    }
    Ok(json!({"deleted": n}))
}

/// A numeric conversion's loss, shared by edits and feature creation. Null entered explicitly is quiet.
fn numeric_loss(input: &Value, v: &Value, ty: FieldType) -> Option<CellLoss> {
    if ty.is_numeric() && v.is_null() && !input.asks_null() {
        Some((
            "{layer}, field '{field}', row {row}: 1 attribute value was written as null because it isn't a number",
            LossCode::DroppedValue,
        ))
    } else if ty == FieldType::Integer {
        let (exact, cut) = coerce_cut(input.clone(), ty);
        match cut {
            Cut::Fraction => Some(("{layer}, field '{field}', row {row}: 1 attribute value lost its fraction", LossCode::ChangedTruncated)),
            // The value given is gone: the range's limit stands in its place.
            Cut::Range => Some((
                "{layer}, field '{field}', row {row}: 1 attribute value was clamped to the 64-bit integer range",
                LossCode::DroppedValue,
            )),
            Cut::Rounded => {
                Some(("{layer}, field '{field}', row {row}: 1 attribute value lost integer precision", LossCode::ChangedRounded))
            }
            Cut::None if &exact != v => {
                Some(("{layer}, field '{field}', row {row}: 1 attribute value lost integer precision", LossCode::ChangedRounded))
            }
            _ => None,
        }
    } else if ty == FieldType::Double && matches!(v, Value::Float(_)) && coerce_cut(input.clone(), ty).1 == Cut::Rounded {
        Some(("{layer}, field '{field}', row {row}: 1 attribute value was rounded to the digits a decimal holds", LossCode::ChangedRounded))
    } else {
        None
    }
}

/// `edit.setValue`: one cell of a layer (checked against its design, which may undo it) or of a
/// standalone table, as its field holds it ([`typed`]), saying what that lost. A table's first
/// copy of shared rows runs on the desktop table worker ([`table_ahead`]).
fn set_value(s: &mut Session, p: &Json) -> CmdResult {
    let class_style = match p.get("classStyle") {
        None => false,
        Some(Json::Bool(on)) => *on,
        Some(_) => return Err(ErrorCode::InvalidParameter.message("classStyle must be true or false")),
    };
    if class_style && matches!(target(s, p)?, Target::Table(_)) {
        return Err("automatic class styling requires a layer, not a standalone table".into());
    }
    if let Some(result) = land_table_edit(s, p, "edit.setValue") {
        return result;
    }
    let t = write_target(s, p)?;
    // A row past `usize` (on a 32-bit build) is no row, not a row it wraps round to.
    let row = usize::try_from(
        p.get("row")
            .and_then(Json::as_u64)
            .ok_or_else(|| super::required_parameter(p, "row", "row is required (a non-negative whole number)"))?,
    )
    .map_err(|_| ErrorCode::RowNotFound.message("no such row"))?;
    let fi = field_of(s, t, ps(p, "field").ok_or_else(|| super::required_parameter(p, "field", "field is required (text)"))?)?;
    let raw = p.get("value").cloned().unwrap_or(Json::Null);
    let input = Value::from_json(&raw);
    let id = match t {
        Target::Layer(id) => id,
        // A table's row: the value, said if it lost something; it has no design to check it against.
        Target::Table(_) => {
            editing_on(s)?;
            let ds = data_mut(s, t)?;
            let (ty, field) = ds.fields.get(fi).map(|f| (f.ty, f.name.clone())).ok_or("no field")?;
            let v = typed(raw, ty)?;
            let loss = numeric_loss(&input, &v, ty);
            // Looked at before writing: a write copies rows shared with the Undo snapshot (#2431).
            if ds.features.row(row).is_none() {
                return Err(ErrorCode::RowNotFound.message("no such row"));
            }
            ds.features.set_value(row, fi, v).ok_or("no such row")?;
            let table = ds.name.clone();
            if let Some(key) = loss {
                notify_loss(s, key, &table, field, row);
            }
            return Ok(Json::Null);
        }
    };
    let l = s.map_mut().layer_mut(id).ok_or("no layer")?;
    let ty = l.dataset.fields.get(fi).map(|f| f.ty).ok_or("no field")?;
    let field = l.dataset.fields.get(fi).map(|f| f.name.clone()).ok_or("no field")?;
    let layer = l.dataset.name.clone();
    if class_style && ty != FieldType::Text {
        return Err("automatic class styling requires a text field".into());
    }
    if class_style && let Some(name) = raw.as_str() {
        rustgis_map::symbology::validate_class_name(name)?;
    }
    let v = typed(raw, ty)?;
    // Keep the existing finite coercion, but say when it discards information.
    let loss = numeric_loss(&input, &v, ty);
    // Looked at before writing: a write copies rows shared with the Undo snapshot (#2431).
    let f = l.dataset.features.row(row).ok_or_else(|| ErrorCode::RowNotFound.message("no such row"))?;
    f.values().nth(fi).ok_or("no such row")?;
    let before = f.to_feature();
    l.dataset.features.set_value(row, fi, v);
    super::design::apply(s, id, vec![super::design::Change { before: Some(before), row: Some(row) }])?;
    if class_style {
        let l = s.map_mut().layer_mut(id).ok_or("no layer")?;
        let ValueRef::Text(value) = l.dataset.value(row, fi) else { return Err("a class needs a non-empty text value".into()) };
        let value = value.to_string();
        // The command transaction rolls back both the cell and styling if either refuses.
        super::layer::ensure_unique_class(l, &field, &value)?;
    }
    if let Some(key) = loss {
        notify_loss(s, key, &layer, field, row);
    }
    Ok(Json::Null)
}

/// `raw` (an `edit.setValue` value) as a value of a `ty` field. A number that isn't finite, a
/// value a date field can't hold, and text that isn't a yes/no word in a yes/no field, are refused.
fn typed(raw: Json, ty: FieldType) -> Result<Value, String> {
    Ok(match raw {
        // A number that isn't finite (NaN, infinity) is no value a number field holds, nor one a
        // project can save: refused, as the attribute table refuses it.
        Json::String(t) if ty.is_numeric() && t.trim().parse::<f64>().is_ok_and(|f| !f.is_finite()) => {
            return Err(format!("'{}' isn't a finite number, which a {} field holds", t.trim(), ty.label()));
        }
        // Text a date or yes/no field can't hold (`soon`, `maybe`) is refused, not stored as null.
        Json::String(t) => match Value::parse(&t, ty) {
            Value::Null
                if (ty.is_temporal() || ty == FieldType::Boolean) && !t.trim().is_empty() && !t.trim().eq_ignore_ascii_case("<null>") =>
            {
                return Err(format!("'{}' isn't a {} value", t.trim(), ty.label()));
            }
            v => v,
        },
        // So is any other value a date or yes/no field can't hold (`20260305`, `0.5`).
        other => match coerce(Value::from_json(&other), ty) {
            Value::Null if (ty.is_temporal() || ty == FieldType::Boolean) && !other.is_null() => {
                return Err(format!("'{other}' isn't a {} value", ty.label()));
            }
            v => v,
        },
    })
}

/// Adds an empty field of a type: long, double, text, boolean, date or datetime. Layer and
/// table rows are filled on the desktop field-edit worker ([`table_ahead`]), with progress
/// and Cancel between rows. Existing column and geometry chunks stay shared.
fn add_field(s: &mut Session, p: &Json) -> CmdResult {
    let landed = match target(s, p)? {
        Target::Layer(_) => land_layer_schema(s, p, "edit.addField"),
        Target::Table(_) => land_table_edit(s, p, "edit.addField"),
    };
    if let Some(result) = landed {
        return result;
    }
    let t = write_target(s, p)?;
    let name = ps(p, "name").map(str::trim).filter(|n| !n.is_empty()).ok_or("name is required")?;
    let field = field_definition(name, ps(p, "type").unwrap_or("double"))?;
    let ds = data_mut(s, t)?;
    if ds.field_index(&field.name).is_some() {
        return Err(rustgis_data::error::ErrorCode::InvalidParameter.message(format!("a field named '{}' already exists", field.name)));
    }
    ds.fields.push(field);
    rustgis_data::progress::begin(ds.features.len());
    // The new column is made with Cancel checked before each row; no shared row is copied.
    ds.features.try_add_columns(1, Value::Null, || rustgis_data::progress::step(1).map_err(|e| e.to_string()))?;
    Ok(Json::Null)
}

/// Validates a field definition using the same names and types as `edit.addField`.
pub(super) fn field_definition(name: &str, type_name: &str) -> Result<Field, String> {
    let name = name.trim();
    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') || name.chars().count() > 64 {
        return Err("field names use letters, digits and _ (at most 64)".into());
    }
    let ty = match type_name.to_ascii_lowercase().as_str() {
        "long" | "integer" | "int" | "short" => FieldType::Integer,
        "double" | "float" | "number" => FieldType::Double,
        "text" | "string" => FieldType::Text,
        "boolean" | "bool" => FieldType::Boolean,
        "date" => FieldType::Date,
        "datetime" | "date-time" | "timestamp" => FieldType::DateTime,
        other => return Err(rustgis_data::error::ErrorCode::InvalidParameter.message(format!("unknown field type '{other}'"))),
    };
    Ok(Field::new(name, ty))
}

/// `edit.convertField`: makes a text field a date or date-time field, reading each value as ISO
/// 8601 by default, or an explicit numeric pattern or spreadsheet epoch (`2026-03-05`;
/// `2026-03-05T14:30:00+02:00`, or with a space for the `T`), or `"roc"` (YYYMMDD). A date field
/// also takes a date-time at midnight without a zone. Values that aren't dates become null, said
/// with their count and the first few, and undo brings them back; digits past the microsecond are
/// rounded off, and said. A field with text and none of it a date is refused and stays text.
/// Refused while a data design (a domain, subtypes, a subtype default, contingent values or a
/// calculation rule) names the field, judged by the field the name reads (the first so named
/// ignoring case), or a definition query or display filter would stop reading with it. Layer and table conversions run on the desktop worker
/// ([`table_ahead`]), with progress and Cancel; a layer read in place is refused as every
/// `edit.*` command is. The shared rows' first copy cannot be interrupted.
/// Parses the target date type of `edit.convertField` for both direct execution and background
/// preparation, distinguishing missing, non-text, and unsupported type values.
fn parse_convert_field_type(p: &Json) -> Result<FieldType, String> {
    let raw = match p.get("type") {
        None => return Err(ErrorCode::MissingParameter.message("type is required")),
        Some(value) => value.as_str().ok_or_else(|| ErrorCode::InvalidParameter.message("type must be text: date or datetime"))?,
    };
    match raw.to_ascii_lowercase().as_str() {
        "date" => Ok(FieldType::Date),
        "datetime" | "date-time" | "timestamp" => Ok(FieldType::DateTime),
        other => Err(ErrorCode::InvalidParameter.message(format!("'{other}' isn't a type a field converts to: date or datetime"))),
    }
}

fn convert_field(s: &mut Session, p: &Json) -> CmdResult {
    // A prepared result has one concrete type: do not consume it while probing another type.
    let landed = match target(s, p)? {
        Target::Layer(_) => land_layer_schema(s, p, "edit.convertField"),
        Target::Table(_) => land_table_edit(s, p, "edit.convertField"),
    };
    if let Some(result) = landed {
        return result;
    }
    let t = write_target(s, p)?;
    let fi = field_of(s, t, ps(p, "field").ok_or("field is required")?)?;
    let ty = parse_convert_field_type(p)?;
    let format = match p.get("format") {
        None => "iso",
        Some(v) => v.as_str().ok_or("format must be a string")?,
    };
    let pivot = p.get("pivotYear").map(|v| v.as_i64().ok_or("pivotYear must be an integer")).transpose()?;
    let reader = rustgis_data::date_format::DateFormat::new(format, pivot)?;
    let (name, Dates { converted, nulled, rounded, examples }) = match t {
        Target::Table(i) => {
            let table = s.project.tables.get(i).ok_or("no such table")?;
            let name = check_table_dates(table, fi, ty)?;
            let ds = data_mut(s, t)?;
            (name, to_dates(ds, fi, ty, &reader)?)
        }
        Target::Layer(id) => {
            let (name, dates, ref_notes) = convert_layer_field(s, id, fi, ty, &reader)?;
            for note in ref_notes {
                s.notify_loss(LossCode::ChangedRepaired, note);
            }
            (name, dates)
        }
    };
    let (kind, one) = if ty == FieldType::Date { ("dates", "a date") } else { ("date-times", "a date-time") };
    if nulled > 0 {
        let rows = if nulled == 1 { "1 row".to_string() } else { format!("{nulled} rows") };
        // Text that asks for null isn't counted (`to_dates`): only text that isn't a date.
        s.say(rustgis_data::loss::Note::loss(
            LossCode::DroppedValue,
            format!("Convert Field: '{name}' holds {kind} now, and is null in {rows} whose text isn't {one}: {}", examples.join(", ")),
        ));
    }
    if rounded > 0 {
        let values = if rounded == 1 { "1 value was".to_string() } else { format!("{rounded} values were") };
        s.say(rustgis_data::loss::Note::loss(
            LossCode::ChangedRounded,
            format!("Convert Field: {values} rounded to the microsecond in '{name}', as more digits than that aren't kept"),
        ));
    }
    Ok(json!({"converted": converted, "null": nulled}))
}

/// Returns a copy of `l`'s scaled diagram with categories reading field `fi` removed, when `l`
/// has a scaled diagram that both uses `fi` and retains at least one other category.
fn scaled_diagram_after_converting(
    l: &rustgis_map::Layer,
    before: &rustgis_data::Dataset,
    fi: usize,
) -> Option<rustgis_map::DiagramSettings> {
    let dg = l.diagram.as_ref()?;
    if !matches!(dg.size, rustgis_map::DiagramSize::Scaled { .. }) {
        return None;
    }
    if !dg.categories.iter().any(|c| before.reads_field(fi, &c.field)) {
        return None;
    }
    let mut remaining = dg.clone();
    remaining.categories.retain(|c| !before.reads_field(fi, &c.field));
    (!remaining.categories.is_empty()).then_some(remaining)
}

/// Field `fi` of layer `id` as dates ([`to_dates`]) and its name, unless something that reads it
/// would stop reading it (see [`convert_field`]). Also cleans numeric-only layer references
/// (size-by, marker rotation, extrusion, diagrams, graduated/proportional/unique renderers, and
/// broken feature expressions) with user-visible notices (#2643).
///
/// Direct desktop `edit.convertField` calls prepare `to_dates` and any scaled diagram range off
/// the UI thread via [`layer_schema_ahead`]. Script-driven layer `edit.convertField` calls run
/// here on the session thread alongside `to_dates`: `workflows::ahead_on_copy` only prepares
/// standalone table edits because layer edits construct their own rows on each run, and both
/// `sum_range_checked` and `to_dates` honour Cancel between rows.
fn convert_layer_field(
    s: &mut Session,
    id: u32,
    fi: usize,
    ty: FieldType,
    reader: &rustgis_data::date_format::DateFormat,
) -> Result<(String, Dates, Vec<NoticeText>), String> {
    let name = check_layer_dates(s, id, fi, ty)?;
    let l = s.map_mut().layer_mut(id).ok_or("no layer")?;
    let before = rustgis_data::Dataset::new(l.dataset.name.clone(), l.dataset.geometry_type, l.dataset.fields.clone());
    // Compute any scaled diagram's remaining range before mutating `l.dataset` so Cancel leaves
    // the layer untouched. Remaining categories are other fields whose values do not change.
    let diagram_range =
        scaled_diagram_after_converting(l, &before, fi).map(|dg| super::diagram::sum_range_checked(&dg, &l.dataset)).transpose()?;
    let dates = to_dates(&mut l.dataset, fi, ty, reader)?;
    let notes = clean_converted_field_refs(l, &before, fi, &name, diagram_range);
    Ok((name, dates, notes))
}

/// Clears or resets layer references that require numeric values or expressions that no longer
/// parse once field `fi` has been converted from text to a date/date-time (#2643). Does not scan
/// feature rows; callers precompute any remaining scaled diagram range with Cancel checks.
fn clean_converted_field_refs(
    l: &mut rustgis_map::Layer,
    before: &rustgis_data::Dataset,
    fi: usize,
    name: &str,
    precomputed_diagram_range: Option<(f64, f64)>,
) -> Vec<NoticeText> {
    let names_converted = |f: &str| before.reads_field(fi, f);
    let broken_expr = |e: &str, numeric_slot: bool| {
        let Ok(parsed_before) = rustgis_data::query::parse_fields(e, before) else { return false };
        if !rustgis_data::query::reads_field(&parsed_before, fi) {
            return false;
        }
        if rustgis_data::query::parse_fields(e, &l.dataset).is_err() {
            return true;
        }
        numeric_slot && rustgis_data::query::given_field(&parsed_before, &|i| i == fi).is_some()
    };
    let mut notes = Vec::new();
    let renderer_uses_converted = matches!(
        l.renderer,
        rustgis_map::Renderer::Graduated { .. } | rustgis_map::Renderer::Proportional { .. } | rustgis_map::Renderer::Unique { .. }
    ) && (l.renderer.field().is_some_and(names_converted)
        || l.renderer.expression().is_some_and(|e| {
            rustgis_data::query::parse_fields(e, before).is_ok_and(|parsed| rustgis_data::query::reads_field(&parsed, fi))
        }));
    if renderer_uses_converted {
        l.renderer = rustgis_map::Renderer::Single(l.renderer.base_symbol());
        notes.push(NoticeText::format(
            "{layer}: its symbology used '{field}', which is now a date field, so it was reset to a single symbol",
            [("layer", l.name.clone().into()), ("field", name.to_string().into())],
        ));
    }
    if l.size_by.as_ref().is_some_and(|b| names_converted(&b.field)) {
        l.size_by = None;
        notes.push(NoticeText::format(
            "{layer}: its markers were sized by '{field}', which is now a date field, so they keep their class sizes",
            [("layer", l.name.clone().into()), ("field", name.to_string().into())],
        ));
    }
    if l.marker_rotation.as_ref().is_some_and(|r| names_converted(&r.field)) {
        l.marker_rotation = None;
        notes.push(NoticeText::format(
            "{layer}: its markers turned by '{field}', which is now a date field, so they are no longer turned",
            [("layer", l.name.clone().into()), ("field", name.to_string().into())],
        ));
    }
    if let Some(x) = &mut l.extrusion {
        let mut what = Vec::new();
        for (read, label) in [(&mut x.field, "height"), (&mut x.base_field, "base")] {
            if read.as_deref().is_some_and(names_converted) {
                *read = None;
                what.push(NoticeText::term(label));
            }
        }
        if !what.is_empty() {
            notes.push(NoticeText::format(
                "{layer}: its extrusion's {what} read '{field}', which is now a date field, so it uses its constant {what}",
                [("layer", l.name.clone().into()), ("what", and_text(what)), ("field", name.to_string().into())],
            ));
        }
    }
    if let Some(dg) = &mut l.diagram
        && dg.categories.iter().any(|c| names_converted(&c.field))
    {
        dg.categories.retain(|c| !names_converted(&c.field));
        if dg.categories.is_empty() {
            l.diagram = None;
            notes.push(NoticeText::format(
                "{layer}: its diagram drew only '{field}', which is now a date field, so it is removed",
                [("layer", l.name.clone().into()), ("field", name.to_string().into())],
            ));
        } else {
            if let (rustgis_map::DiagramSize::Scaled { min_size, max_size, .. }, Some((min, max))) = (dg.size, precomputed_diagram_range) {
                dg.size = rustgis_map::DiagramSize::Scaled { min_size, max_size, min, max };
            }
            notes.push(NoticeText::format(
                "{layer}: its diagram drew '{field}', which is now a date field, so that slice or bar is removed",
                [("layer", l.name.clone().into()), ("field", name.to_string().into())],
            ));
        }
    }
    if let Some(h) = l.aggregation.as_mut().and_then(|a| a.heat.as_mut())
        && h.weight.as_deref().is_some_and(|w| broken_expr(w, true))
    {
        h.weight = None;
        notes.push(NoticeText::format(
            "{layer}: its heat map's weight read '{field}', which is now a date field, so each point counts 1",
            [("layer", l.name.clone().into()), ("field", name.to_string().into())],
        ));
    }
    let mut symbol_gone = Vec::new();
    for (slot, label, numeric) in [
        (&mut l.symbol_by.size, "size", true),
        (&mut l.symbol_by.fill, "fill colour", false),
        (&mut l.symbol_by.stroke, "outline colour", false),
        (&mut l.symbol_by.stroke_width, "outline width", true),
        (&mut l.symbol_by.angle, "angle", true),
        (&mut l.symbol_by.gradient_from, "gradient's first colour", false),
        (&mut l.symbol_by.gradient_to, "gradient's last colour", false),
    ] {
        if slot.as_deref().is_some_and(|e| broken_expr(e, numeric)) {
            *slot = None;
            symbol_gone.push(NoticeText::term(label));
        }
    }
    if !symbol_gone.is_empty() {
        let template = if symbol_gone.len() == 1 {
            "{layer}: its symbol's {parts} expression could not read '{field}' as dates, so it is removed"
        } else {
            "{layer}: its symbol's {parts} expressions could not read '{field}' as dates, so they are removed"
        };
        notes.push(NoticeText::format(
            template,
            [("layer", l.name.clone().into()), ("parts", and_text(symbol_gone)), ("field", name.to_string().into())],
        ));
    }
    let mut label_gone = Vec::new();
    for c in std::iter::once(&mut l.labels.default).chain(l.labels.classes.iter_mut()) {
        let mut gone = Vec::new();
        for (slot, label, numeric) in [(&mut c.by.size, "size", true), (&mut c.by.color, "colour", false), (&mut c.by.angle, "angle", true)]
        {
            if slot.as_deref().is_some_and(|e| broken_expr(e, numeric)) {
                *slot = None;
                gone.push(NoticeText::term(label));
            }
        }
        if !gone.is_empty() {
            label_gone.push(NoticeText::format("{class}'s {parts}", [("class", c.name.clone().into()), ("parts", and_text(gone))]));
        }
    }
    if !label_gone.is_empty() {
        notes.push(NoticeText::format(
            "{layer}: its label expressions could not read '{field}' as dates, so they are removed: {parts}",
            [("layer", l.name.clone().into()), ("field", name.to_string().into()), ("parts", semi_text(label_gone))],
        ));
    }
    notes
}

/// Checks every schema consumer again when prepared dates land, so concurrent design edits
/// cannot make the new type unreadable. Does not scan or copy feature rows.
fn check_layer_dates(s: &Session, id: u32, fi: usize, ty: FieldType) -> Result<String, String> {
    let l = s.map().layer(id).ok_or("no layer")?;
    let field = l.dataset.fields.get(fi).ok_or("no such field")?;
    let name = field.name.clone();
    if field.ty != FieldType::Text {
        return Err(format!("'{name}' is a {} field: only a text field converts to dates", field.ty.label()));
    }
    // Design reads its field by name as the first so named ignoring case (#1955).
    let names = |f: &str| l.dataset.reads_field(fi, f);
    let d = &l.design;
    let designed = d.domains.iter().any(|x| names(&x.field))
        || d.subtypes.as_ref().is_some_and(|st| names(&st.field) || st.subtypes.iter().any(|s| s.defaults.iter().any(|(f, _)| names(f))))
        || d.contingent.iter().any(|c| c.fields.iter().any(|f| names(f)))
        || d.rules.iter().any(|r| r.kind == rustgis_map::design::RuleKind::Calculation && names(&r.field));
    if designed {
        return Err(format!(
            "'{name}' has a domain, subtypes, subtype defaults, contingent values or a calculation rule, which hold or write text: remove them first"
        ));
    }
    // Saving edits writes values, not column types: the table's column would stay text.
    if l.gpkg.is_some() {
        return Err(format!(
            "'{name}' is a text column of the GeoPackage table being edited, and saving can't change a column's type: export the layer, or convert it in the file"
        ));
    }
    if l.postgis.is_some() {
        return Err(format!(
            "'{name}' is a text column of the PostGIS table being edited, and saving can't change a column's type: change it in the database"
        ));
    }
    // A filter that compares the text with a number stops reading once it's a date.
    let mut schema = rustgis_data::Dataset::new(l.dataset.name.clone(), l.dataset.geometry_type, l.dataset.fields.clone());
    if let Some(f) = schema.fields.get_mut(fi) {
        f.ty = ty;
    }
    let reads =
        |q: &str| rustgis_data::query::parse_fields(q, &l.dataset).is_err() || rustgis_data::query::parse_fields(q, &schema).is_ok();
    if let Some(q) = l.definition_query.as_deref().filter(|q| !reads(q)) {
        return Err(format!("the definition query ({q}) wouldn't read '{name}' as dates: change or clear it first"));
    }
    if let Some(f) = l.display_filters.iter().find(|f| !reads(&f.where_)) {
        return Err(format!("display filter '{}' wouldn't read '{name}' as dates: change or remove it first", f.name));
    }
    // Classes or labels by an expression would stop drawing by it, as Delete Field says.
    if l.renderer.expression().is_some_and(|e| !reads(e)) {
        return Err(format!("the symbology's expression wouldn't read '{name}' as dates: change it first"));
    }
    for c in std::iter::once(&l.labels.default).chain(&l.labels.classes) {
        if c.by.text.as_deref().is_some_and(|t| !reads(t)) {
            return Err(format!("the labels' text expression wouldn't read '{name}' as dates: change it first"));
        }
        if c.where_.as_deref().is_some_and(|w| !reads(w)) {
            return Err(format!("label class '{}' wouldn't read '{name}' as dates: change its clause first", c.name));
        }
        // (Nor is a date a number to rank by: a priority can't give the field's own value.)
        let gives = |t: &str| {
            rustgis_data::query::parse_fields(t, &l.dataset).is_ok_and(|e| rustgis_data::query::given_field(&e, &|i| i == fi).is_some())
        };
        if c.priority.as_deref().is_some_and(|t| !reads(t) || gives(t)) {
            return Err(format!("label class '{}' wouldn't rank its labels by '{name}' as dates: change its priority field first", c.name));
        }
    }
    // An attribute rule that stops reading would stop checking or calculating, without a word.
    let rule_reads = |r: &rustgis_map::design::AttributeRule, ds: &rustgis_data::Dataset| match r.kind {
        rustgis_map::design::RuleKind::Calculation => Calculation::parse(&r.expression, ds).is_ok(),
        rustgis_map::design::RuleKind::Constraint => rustgis_data::query::parse_fields(&r.expression, ds).is_ok(),
    };
    if let Some(r) = l.design.rules.iter().find(|r| rule_reads(r, &l.dataset) && !rule_reads(r, &schema)) {
        return Err(format!("attribute rule '{}' wouldn't read '{name}' as dates: change or remove it first", r.name));
    }
    Ok(name)
}

/// Checks whether converting field `fi` of a standalone table to `ty` is allowed and keeps its
/// definition query readable, matching [`check_layer_dates`].
fn check_table_dates(table: &crate::project::Table, fi: usize, ty: FieldType) -> Result<String, String> {
    let field = table.dataset.fields.get(fi).ok_or("no such field")?;
    let name = field.name.clone();
    if field.ty != FieldType::Text {
        return Err(format!("'{name}' is a {} field: only a text field converts to dates", field.ty.label()));
    }
    let mut schema = rustgis_data::Dataset::new(table.dataset.name.clone(), table.dataset.geometry_type, table.dataset.fields.clone());
    if let Some(f) = schema.fields.get_mut(fi) {
        f.ty = ty;
    }
    let reads =
        |q: &str| rustgis_data::query::parse_fields(q, &table.dataset).is_err() || rustgis_data::query::parse_fields(q, &schema).is_ok();
    if let Some(q) = table.definition_query.as_deref().filter(|q| !reads(q)) {
        return Err(format!("the definition query ({q}) wouldn't read '{name}' as dates: change or clear it first"));
    }
    Ok(name)
}

/// Refuses deleting field `fi` of a standalone table while its definition query reads it.
fn check_table_delete_field(table: &crate::project::Table, fi: usize) -> Result<(), String> {
    let name = table.dataset.fields.get(fi).map(|f| f.name.as_str()).unwrap_or_default();
    let needs = |q: &str| rustgis_data::query::parse_fields(q, &table.dataset).is_ok_and(|e| rustgis_data::query::reads_field(&e, fi));
    if let Some(q) = table.definition_query.as_deref().filter(|q| needs(q)) {
        return Err(format!("the definition query ({q}) uses '{name}': change or clear it first"));
    }
    Ok(())
}

/// What turning a text field into dates did ([`to_dates`]).
struct Dates {
    /// Values that became dates.
    converted: usize,
    /// Values whose text wasn't a date, now null.
    nulled: usize,
    /// Date-times whose digits past the microsecond were rounded off.
    rounded: usize,
    /// The first few texts that weren't dates.
    examples: Vec<String>,
}

/// Makes text field `fi` of `ds` a `ty` (date or date-time) field: how many values became dates,
/// how many became null, how many were rounded to the microsecond, and the first few nulled.
/// A field with text and none of it a date is refused and left as it is.
fn to_dates(ds: &mut Dataset, fi: usize, ty: FieldType, reader: &rustgis_data::date_format::DateFormat) -> Result<Dates, String> {
    let name = ds.fields.get(fi).map(|f| f.name.clone()).unwrap_or_default();
    let mut out = Dates { converted: 0, nulled: 0, rounded: 0, examples: Vec::new() };
    let mut dates = Vec::with_capacity(ds.features.len());
    rustgis_data::progress::begin(ds.features.len());
    for f in ds.features.rows() {
        rustgis_data::progress::step(1).map_err(|e| e.to_string())?;
        let Some(v) = f.values().nth(fi) else {
            dates.push(None);
            continue;
        };
        let (date, cut) = match v {
            v if v.asks_null() => (Value::Null, false),
            ValueRef::Text(t) => reader.parse(t, ty),
            other => reader.parse(&other.to_string(), ty),
        };
        if date.is_null() && !v.asks_null() {
            out.nulled += 1;
            if out.examples.len() < 3 {
                let text: String = v.to_string().chars().map(rustgis_data::io::dbf_notice_char).collect();
                let short: String = text.chars().take(40).collect();
                out.examples.push(if short.len() < text.len() { format!("'{short}…'") } else { format!("'{short}'") });
            }
        }
        out.converted += usize::from(!date.is_null());
        out.rounded += usize::from(cut);
        dates.push(Some(date));
    }
    if out.converted == 0 && out.nulled > 0 {
        let one = if ty == FieldType::Date { "a date" } else { "a date-time" };
        return Err(format!(
            "'{name}' stays text: none of its values is {one} ({}), first {}",
            reader.description(),
            out.examples.first().map_or("", String::as_str)
        ));
    }
    for (row, date) in dates.into_iter().enumerate() {
        if let Some(date) = date {
            ds.features.set_value(row, fi, date);
        }
    }
    ds.features.pack_column(fi);
    if let Some(f) = ds.fields.get_mut(fi) {
        f.ty = ty;
    }
    Ok(out)
}

/// The longest field alias `edit.fieldAlias` takes, in characters (GeoPackage's and the File
/// Geodatabase's alias columns hold 255).
const ALIAS_MAX: usize = 255;

/// `edit.fieldAlias`: names the field's column for display (the attribute table's header, layout
/// tables, search results) without renaming the field, so expressions, symbology, labels and the
/// file keep reading it by its name. An empty alias, null, or the field's own name shows the name
/// again. Only the field list changes, so a table's rows are never scanned and the edit runs on
/// the frame for every caller.
fn field_alias(s: &mut Session, p: &Json) -> CmdResult {
    let t = target(s, p)?;
    let fi = field_of(s, t, ps(p, "field").ok_or("field is required")?)?;
    let alias = match p.get("alias") {
        None | Some(Json::Null) => None,
        Some(Json::String(a)) => Some(a.trim()),
        Some(_) => return Err("alias is text, or null to show the field's name".into()),
    };
    if let Some(a) = alias
        && a.chars().count() > ALIAS_MAX
    {
        return Err(format!("an alias is at most {ALIAS_MAX} characters"));
    }
    let field = data_mut(s, t)?.fields.get_mut(fi).ok_or("no such field")?;
    field.alias = alias.filter(|a| !a.is_empty() && *a != field.name).map(str::to_string);
    Ok(json!({"field": field.name, "alias": field.alias}))
}

/// The time zone this computer is set to, offered when one is set on a field and never read for a
/// value: asked of the system once.
pub fn system_time_zone() -> Option<Zone> {
    static ZONE: std::sync::OnceLock<Option<Zone>> = std::sync::OnceLock::new();
    *ZONE.get_or_init(|| iana_time_zone::get_timezone().ok().and_then(|name| Zone::find(&name)))
}

/// The clock times of a field counted for [`field_time_zone`] on a worker, and what they were
/// counted from.
struct ZoneCount {
    /// The project ([`Session::opened`]) and the layer or table it was asked for: with none named,
    /// another may be the active one by the time it lands.
    of: (u64, Target),
    rows: rustgis_data::Features,
    column: usize,
    zone: Option<Zone>,
    unclear: Result<Unclear, String>,
}

/// What `edit.fieldTimeZone`'s parameters name: the data, its field and the zone.
fn time_zone_target(s: &Session, p: &Json) -> Result<(Target, usize, Option<Zone>), String> {
    let t = target(s, p)?;
    let fi = field_of(s, t, ps(p, "field").ok_or("field is required")?)?;
    let zone = match p.get("zone") {
        None | Some(Json::Null) => None,
        Some(Json::String(z)) if z.trim().is_empty() => None,
        Some(Json::String(z)) => Some(Zone::named(z)?),
        Some(_) => return Err("zone is a time zone's name, such as America/Chicago, or null for none".into()),
    };
    let field = data(s, t)?.fields.get(fi).ok_or("no such field")?;
    if field.ty != FieldType::DateTime {
        let hint = if field.ty == FieldType::Text { ": convert it to date-times first (edit.convertField)" } else { "" };
        return Err(format!("'{}' is a {} field, and only a date-time field has a time zone{hint}", field.name, field.ty.label()));
    }
    Ok((t, fi, zone))
}

const ZONE_COUNT: &str = "edit.fieldTimeZone";

/// How many of column `fi`'s date-times without a zone aren't one moment in `zone`.
fn count_unclear(rows: &rustgis_data::Features, fi: usize, zone: Zone) -> Result<Unclear, String> {
    let mut unclear = Unclear::default();
    rustgis_data::progress::begin(rows.len());
    for r in 0..rows.len() {
        rustgis_data::progress::step(1).map_err(|e| e.to_string())?;
        if let rustgis_data::ValueRef::DateTime(t) = rows.value(r, fi)
            && t.offset().is_none()
        {
            unclear.count(zone.offset(t.micros()).1);
        }
    }
    Ok(unclear)
}

/// Counts them on a worker, which has none to count when the zone is cleared. The rows are shared
/// with the layer or table, not copied. A request that is wrong gives nothing: the command says why.
fn time_zone_ahead(s: &Session, p: &Json) -> Option<super::reads::ReadWork> {
    let (t, column, zone) = time_zone_target(s, p).ok()?;
    let of = (s.opened, t);
    let rows = data(s, t).ok()?.features.clone();
    let retained = s.undo_memory.readers().retain(rows.pieces().collect());
    Some(super::reads::ahead("Set Time Zone", ZONE_COUNT.into(), move || {
        let _retained = retained;
        let unclear = zone.map_or(Ok(Unclear::default()), |zone| count_unclear(&rows, column, zone));
        ZoneCount { of, rows, column, zone, unclear }
    }))
}

/// `edit.fieldTimeZone`: says which time zone a field's date-times without one are in. Only the
/// field list changes: the values stay as written, and are read there where a moment is needed.
/// Those that aren't one moment there are counted and said, on a worker in the desktop app. A
/// layer read in place has only its features in view to count, and says so.
fn field_time_zone(s: &mut Session, p: &Json) -> CmdResult {
    let (t, fi, zone) = time_zone_target(s, p)?;
    let ds = data(s, t)?;
    let what = format!("{}: '{}'", rustgis_data::io::dbf_notice_name(&ds.name), ds.fields.get(fi).map_or("", |f| f.name.as_str()));
    let in_view = ds.windowed.then_some(ds.features.len());
    let ahead = super::reads::take::<ZoneCount>(s, ZONE_COUNT);
    let rows = &data(s, t)?.features;
    let unclear = match (ahead, zone) {
        (Some(a), _) if a.of == (s.opened, t) && a.column == fi && a.zone == zone && a.rows.shares(rows) => a.unclear?,
        // Counting again here would hold the window.
        (Some(_), _) => return Err(format!("{what}: the data changed while its date-times were checked: set the time zone again")),
        (None, Some(zone)) => count_unclear(rows, fi, zone)?,
        (None, None) => Unclear::default(),
    };
    let field = data_mut(s, t)?.fields.get_mut(fi).ok_or("no such field")?;
    field.zone = zone;
    let name = field.name.clone();
    if let Some(zone) = zone {
        for note in unclear.notes(&what, zone) {
            s.say(note);
        }
        if let Some(n) = in_view {
            s.notify(
                format!(
                    "{what}: only the {n} features in view were checked for times clocks in {zone} skip or show twice, as the layer is read in place"
                ),
                false,
            );
        }
    }
    Ok(json!({"field": name, "zone": zone, "skipped": unclear.skipped, "repeated": unclear.repeated}))
}

/// `edit.deleteField`: removes a field and the references to it (symbology and its expressions
/// by feature, labels and their expressions by feature, the data design, relationships, diagrams,
/// the extrusion's height and base, the marker rotation, a heat map's weight), or refuses while
/// the definition query, a display filter or the time slider reads it.
/// A standalone table's field is removed unless the table's definition query reads it. Its rows
/// are changed on the desktop worker ([`table_ahead`]), with progress and Cancel.
fn delete_field(s: &mut Session, p: &Json) -> CmdResult {
    if let Some(result) = land_table_edit(s, p, "edit.deleteField") {
        return result;
    }
    let t = write_target(s, p)?;
    let fi = field_of(s, t, ps(p, "field").ok_or("field is required")?)?;
    let Target::Layer(id) = t else {
        if let Target::Table(i) = t {
            let table = s.project.tables.get(i).ok_or("no such table")?;
            check_table_delete_field(table, fi)?;
        }
        let ds = data_mut(s, t)?;
        if fi < ds.fields.len() {
            ds.fields.remove(fi);
            rustgis_data::progress::begin(ds.features.len());
            ds.features.try_remove_column(fi, || rustgis_data::progress::step(1)).map_err(|e| e.to_string())?;
        }
        return Ok(json!({"rulesRemoved": 0}));
    };
    let map = s.map();
    let l = map.layer(id).ok_or("no layer")?;
    // A definition query or display filter that reads the field would stop reading without it,
    // and the layer would then draw and export the rows it leaves out: refused, naming it. What a
    // filter reads is the field its parse resolves to, so a name matching another but for case,
    // or a field named like a keyword, is judged by the field it actually reads.
    let name = l.dataset.fields.get(fi).map(|f| f.name.clone()).unwrap_or_default();
    let needs = |q: &str| rustgis_data::query::parse_fields(q, &l.dataset).is_ok_and(|e| rustgis_data::query::reads_field(&e, fi));
    if let Some(q) = l.definition_query.as_deref().filter(|q| needs(q)) {
        return Err(format!("the definition query ({q}) uses '{name}': change or clear it first"));
    }
    if let Some(f) = l.display_filters.iter().find(|f| needs(&f.where_)) {
        return Err(format!("display filter '{}' uses '{name}': change or remove it first", f.name));
    }
    // The time slider shows the rows whose dates fall in its window: without its field it would
    // show every row, so it is refused like a filter (#2147). Judged by the field the binding
    // reads, which may be named in another case.
    if l.time.as_ref().is_some_and(|t| l.dataset.field_index(&t.field) == Some(fi)) {
        return Err(format!("the layer is bound to the time slider by '{name}': unbind it first"));
    }
    let read_before = l.renderer.expression().is_some_and(|e| rustgis_data::query::parse_fields(e, &l.dataset).is_ok());
    // The renderer's classes by an expression, and the attribute rules, that read the field, found
    // while it is there: one that read it would otherwise go on to read a field named the same but
    // for case, without a word (#1955).
    let expression_read = l.renderer.expression().is_some_and(needs);
    let rules_read: Vec<bool> = l
        .design
        .rules
        .iter()
        .map(|r| match r.kind {
            rustgis_map::design::RuleKind::Calculation => Calculation::parse(&r.expression, &l.dataset).is_ok_and(|c| c.reads_field(fi)),
            rustgis_map::design::RuleKind::Constraint => needs(&r.expression),
        })
        .collect();
    // The heat map's weight that reads the field, found while it is there (#882 piece 8b).
    let heat_read = l.aggregation.as_ref().and_then(|a| a.heat.as_ref()).and_then(|h| h.weight.as_deref()).is_some_and(needs);
    // The symbol's expressions by feature that read the field, found while it is there (#2081).
    let by = &l.symbol_by;
    let by_read = [&by.size, &by.fill, &by.stroke, &by.stroke_width, &by.angle, &by.gradient_from, &by.gradient_to]
        .map(|t| t.as_deref().is_some_and(needs));
    // And the labels' expressions by feature that read it, class by class, Default first (#2147).
    let label_read: Vec<[bool; 5]> = std::iter::once(&l.labels.default)
        .chain(&l.labels.classes)
        .map(|c| [&c.by.text, &c.by.size, &c.by.color, &c.by.angle, &c.priority].map(|t| t.as_deref().is_some_and(needs)))
        .collect();
    // And the label classes' clauses that read it: one that still parses without it would go on to
    // read a field named the same but for case (#1955).
    let clause_read: Vec<bool> =
        std::iter::once(&l.labels.default).chain(&l.labels.classes).map(|c| c.where_.as_deref().is_some_and(needs)).collect();
    // A Default class still as the layer made it loses nothing by starting again: that restart isn't said.
    let default_untouched = l.labels.default == rustgis_map::LabelClass::default_for(&l.dataset);
    // What the layer keeps by a field's name (renderer, labels, design, diagram…) read the deleted
    // field when it names it in any case and the field is the first so named
    // ([`Dataset::reads_field`]). A name that read a twin left keeps it; one that read the deleted
    // field would go on to read the twin, so it goes too (#1955).
    let read = l.dataset.reads_field(fi, &name);
    // Whether a field named the same but for case is left: what named the deleted one would read it.
    let twin_left = read && l.dataset.has_case_twin(&name);
    // Relationships that read the deleted field at either end, judged while the field is still
    // there by the same layer and field resolution `data.related` uses (#5413).
    let end_reads =
        |layer: &str, key: &str| map.layer_by_name(layer).is_some_and(|target| target.id == id) && l.dataset.field_index(key) == Some(fi);
    let relationships_read: Vec<bool> = map
        .editing
        .relationships
        .iter()
        .map(|r| end_reads(&r.origin, &r.origin_key) || end_reads(&r.destination, &r.destination_key))
        .collect();
    let l = s.map_mut().layer_mut(id).ok_or("no layer")?;
    let names_removed = |f: &str| read && f.eq_ignore_ascii_case(&name);
    let removed = l.dataset.fields.remove(fi).name;
    l.dataset.features.remove_column(fi);
    // Nothing may keep referring to the deleted field.
    // (Classes by an expression that read until now go the same way.)
    let unread = expression_read
        || read_before && l.renderer.expression().is_some_and(|e| rustgis_data::query::parse_fields(e, &l.dataset).is_err());
    let mut single = None;
    if unread || l.renderer.field().is_some_and(names_removed) {
        l.renderer = rustgis_map::Renderer::Single(l.renderer.base_symbol());
        single = Some(l.name.clone());
    }
    // Nor the labels' expressions by feature (#2147): one that read the field is removed, and the
    // label draws as without it. Judged by the field it read, as the symbol's are. Said once for
    // the layer, naming each class's parts.
    // (The priority apart: its loss has a code.)
    let (mut label_gone, mut priority_gone) = (Vec::new(), Vec::new());
    let classes = std::iter::once(&mut l.labels.default).chain(l.labels.classes.iter_mut());
    for (c, read) in classes.zip(&label_read) {
        let by = &mut c.by;
        let parts = [(&mut by.text, "text"), (&mut by.size, "size"), (&mut by.color, "colour"), (&mut by.angle, "angle")];
        let mut gone = Vec::new();
        for ((text, part), read) in parts.into_iter().zip(read) {
            if *read {
                *text = None;
                gone.push(NoticeText::term(part));
            }
        }
        if read.last() == Some(&true) {
            // (The next priority set isn't reversed for this one.)
            (c.priority, c.priority_reversed) = (None, false);
            priority_gone.push((
                NoticeText::format("{class}'s {part}", [("class", c.name.clone().into()), ("part", NoticeText::term("priority"))]),
                1,
            ));
        }
        if !gone.is_empty() {
            let count = gone.len();
            label_gone
                .push((NoticeText::format("{class}'s {parts}", [("class", c.name.clone().into()), ("parts", and_text(gone))]), count));
        }
    }
    // A class whose clause read it and would now read a field named the same but for case is
    // turned off, so it labels nothing, as a class whose clause no longer reads labels nothing; its
    // clause is kept to edit. Said once, naming the classes.
    let mut clauses_gone = Vec::new();
    let classes = std::iter::once(&mut l.labels.default).chain(l.labels.classes.iter_mut());
    for (c, read) in classes.zip(&clause_read) {
        if *read && c.where_.as_deref().is_some_and(|w| rustgis_data::query::parse_fields(w, &l.dataset).is_ok()) {
            c.visible = false;
            clauses_gone.push(c.name.clone());
        }
    }
    let clause_note = (!clauses_gone.is_empty()).then(|| {
        let key = if clauses_gone.len() == 1 {
            "{layer}: the clause of its label class {classes} read the deleted field {field}, so the class is turned off"
        } else {
            "{layer}: the clause of its label classes {classes} read the deleted field {field}, so the classes are turned off"
        };
        NoticeText::format(
            key,
            [
                ("layer", l.name.clone().into()),
                ("classes", NoticeText::list_capped(clauses_gone.into_iter().map(NoticeText::from).collect())),
                ("field", removed.clone().into()),
            ],
        )
    });
    let [label_note, priority_note] = [label_gone, priority_gone].map(|mut gone| match gone.len() {
        0 => None,
        1 => {
            let (one, n) = gone.pop()?;
            let key = if n == 1 {
                "{layer}: its label class {parts} expression read the deleted field {field}, so it is removed"
            } else {
                "{layer}: its label class {parts} expressions read the deleted field {field}, so they are removed"
            };
            Some(NoticeText::format(key, [("layer", l.name.clone().into()), ("parts", one), ("field", removed.clone().into())]))
        }
        _ => Some(NoticeText::format(
            "{layer}: its label expressions read the deleted field {field}, so they are removed: {parts}",
            [
                ("layer", l.name.clone().into()),
                ("field", removed.clone().into()),
                ("parts", semi_text(gone.into_iter().map(|(class, _)| class))),
            ],
        )),
    });
    // The layer's labels turn off if the Default class was on it, which starts again from the
    // layer's first name-like field (keeping its name, clause, visibility and the expressions left),
    // said; by a text expression that still reads, Default only loses the field. Another class on
    // it labels with Default's field instead. A class clause naming it no longer reads, and takes
    // no features, which go on to the next class: it is kept to edit, not dropped with its text
    // symbol; a class whose clause would read its twin was turned off above.
    // A class whose callout lines start at the deleted field loses its line setting: it can't come
    // back. Counted before Default starts again, which clears its own (added below).
    let mut lines_gone = l.labels.drop_callout_lines(|f| f.iter().any(|n| names_removed(n)));
    let mut restart_note = None;
    if names_removed(&l.labels.default.field) {
        let by_text = l.labels.default.by.text.as_deref().is_some_and(|t| rustgis_data::query::parse_fields(t, &l.dataset).is_ok());
        if by_text {
            l.labels.default.field.clear();
        } else {
            let was_on = l.labels.enabled;
            // Starting again clears Default's line setting with the rest of its symbol, though its
            // fields may be there still, whether or not its callouts are on: it is saved data, said
            // in the same notice as the classes whose line started at the field (#4558).
            if l.labels.default.callout_from.is_some() {
                lines_gone.push(l.labels.default.name.clone());
            }
            l.labels.restart_default(&l.dataset);
            let d = &l.labels.default;
            let on = if d.field.is_empty() { "with no field and".to_string() } else { format!("on field {} with", d.field) };
            let off = if was_on { ", and the labels are turned off" } else { "" };
            restart_note = (was_on || !default_untouched).then(|| {
                format!(
                    "{}: its label class {} labelled the deleted field {removed}, so it starts again {on} the default text symbol{off}",
                    l.name, d.name
                )
            });
        }
    }
    // Another class on the deleted field labels with Default's field instead, said (#1955). One
    // whose text is an expression shows the same text either way.
    let moved = l.labels.repoint_fields(&l.dataset, names_removed);
    let lines_note = (!lines_gone.is_empty()).then(|| {
        NoticeText::format(
            "{layer}: deleting the field {field} removes the callout line setting of its label class(es) {classes}",
            [
                ("layer", l.name.clone().into()),
                ("classes", super::items::class_names_said(&lines_gone).into()),
                ("field", removed.clone().into()),
            ],
        )
    });
    let moved_note = (!moved.is_empty()).then(|| {
        let on = match l.labels.classes.iter().find(|c| moved.contains(&c.name)).map(|c| c.field.as_str()) {
            Some(f) if !f.is_empty() => NoticeText::format("field {field}", [("field", f.to_string().into())]),
            _ => NoticeText::term("no field"),
        };
        let key = if moved.len() == 1 {
            "{layer}: its label class {classes} used the deleted field {field}, so it labels {on}"
        } else {
            "{layer}: its label classes {classes} used the deleted field {field}, so they label {on}"
        };
        NoticeText::format(
            key,
            [("layer", l.name.clone().into()), ("classes", moved.join(", ").into()), ("field", removed.clone().into()), ("on", on)],
        )
    });
    // A definition query that reads the field was refused above; one that already didn't read is
    // kept as it is, so its text isn't lost.
    // Nor its data design: domains, subtypes, subtype defaults, contingent values, and rules that
    // used it, said once with what went (#1955).
    let d = &mut l.design;
    let mut design_gone = Vec::new();
    let domains = d.domains.len();
    d.domains.retain(|x| !names_removed(&x.field));
    match domains - d.domains.len() {
        0 => {}
        1 => design_gone.push(NoticeText::term("its domain")),
        n => design_gone.push(NoticeText::format("{count} domains", [("count", n.to_string().into())])),
    }
    if d.subtypes.as_ref().is_some_and(|st| names_removed(&st.field)) {
        d.subtypes = None;
        design_gone.push(NoticeText::term("the subtypes"));
    }
    if let Some(st) = &mut d.subtypes {
        let mut defaults = 0;
        for sub in &mut st.subtypes {
            let before = sub.defaults.len();
            sub.defaults.retain(|(f, _)| !names_removed(f));
            defaults += before - sub.defaults.len();
        }
        match defaults {
            0 => {}
            1 => design_gone.push(NoticeText::term("1 subtype default")),
            n => design_gone.push(NoticeText::format("{count} subtype defaults", [("count", n.to_string().into())])),
        }
    }
    let quoted = |names: Vec<String>| names.iter().map(|n| format!("'{n}'")).collect::<Vec<_>>().join(", ");
    let contingent: Vec<String> =
        d.contingent.iter().filter(|c| c.fields.iter().any(|f| names_removed(f))).map(|c| c.name.clone()).collect();
    d.contingent.retain(|c| !c.fields.iter().any(|f| names_removed(f)));
    if !contingent.is_empty() {
        design_gone.push(NoticeText::format("contingent values {names}", [("names", quoted(contingent).into())]));
    }
    let ds = rustgis_data::Dataset::new(l.dataset.name.clone(), l.dataset.geometry_type, l.dataset.fields.clone());
    let reads_on = |r: &rustgis_map::design::AttributeRule| {
        !names_removed(&r.field)
            && match r.kind {
                rustgis_map::design::RuleKind::Calculation => Calculation::parse(&r.expression, &ds).is_ok(),
                rustgis_map::design::RuleKind::Constraint => rustgis_data::query::parse_fields(&r.expression, &ds).is_ok(),
            }
    };
    // The rules that read the field (judged before it went) or no longer read without it are
    // removed, by name, and said below.
    let keep: Vec<bool> = d.rules.iter().zip(&rules_read).map(|(r, read)| !read && reads_on(r)).collect();
    let mut dropped: Vec<String> = d.rules.iter().zip(&keep).filter(|(_, keep)| !**keep).map(|(r, _)| r.name.clone()).collect();
    let mut kept = keep.iter();
    d.rules.retain(|_| kept.next().copied().unwrap_or(true));
    let removed_rules = dropped.len();
    let rules_note = (!dropped.is_empty()).then(|| {
        dropped.sort();
        format!(
            "{}: deleting field {removed} removed {} attribute rule(s) that used it or no longer read: {}",
            l.dataset.name,
            removed_rules,
            dropped.join(", ")
        )
    });
    let design_note = (!design_gone.is_empty()).then(|| {
        NoticeText::format(
            "{layer}: its data design used the deleted field {field}, so it loses {parts}",
            [("layer", l.name.clone().into()), ("field", removed.clone().into()), ("parts", and_text(design_gone))],
        )
    });
    // Nor its diagram: the field's slice or bar goes, the range of sums a scaled size grows over is
    // measured again without it, and a diagram left with no field goes too. Said once.
    let mut diagram_note = None;
    if let Some(dg) = &mut l.diagram
        && dg.categories.iter().any(|c| names_removed(&c.field))
    {
        dg.categories.retain(|c| !names_removed(&c.field));
        if dg.categories.is_empty() {
            l.diagram = None;
            diagram_note = Some(format!("{}: its diagram drew only the deleted field {removed}, so it is removed", l.name));
        } else {
            if let rustgis_map::DiagramSize::Scaled { min_size, max_size, .. } = dg.size {
                let (min, max) = super::diagram::sum_range(dg, &l.dataset);
                dg.size = rustgis_map::DiagramSize::Scaled { min_size, max_size, min, max };
            }
            diagram_note = Some(format!("{}: its diagram drew the deleted field {removed}, so that slice or bar is removed", l.name));
        }
    }
    // Nor its extrusion (#2081): a height or base read from the field goes back to its constant,
    // said once for both. Nor its marker rotation, which goes: the markers stop turning.
    let mut extrusion_note = None;
    if let Some(x) = &mut l.extrusion {
        let mut what = Vec::new();
        for (read, name) in [(&mut x.field, "height"), (&mut x.base_field, "base")] {
            if read.as_deref().is_some_and(names_removed) {
                *read = None;
                what.push(NoticeText::term(name));
            }
        }
        if !what.is_empty() {
            extrusion_note = Some(NoticeText::format(
                "{layer}: its extrusion's {what} read the deleted field {field}, so it uses its constant {what}",
                [("layer", l.name.clone().into()), ("what", and_text(what)), ("field", removed.clone().into())],
            ));
        }
    }
    let mut rotation_note = None;
    if l.marker_rotation.as_ref().is_some_and(|r| names_removed(&r.field)) {
        l.marker_rotation = None;
        rotation_note = Some(NoticeText::format(
            "{layer}: its markers turned by the deleted field {field}, so they are no longer turned",
            [("layer", l.name.clone().into()), ("field", removed.clone().into())],
        ));
    }
    // Nor its heat map's weight: each point counts 1 again.
    let mut heat_note = None;
    if heat_read && let Some(h) = l.aggregation.as_mut().and_then(|a| a.heat.as_mut()) {
        h.weight = None;
        heat_note = Some(NoticeText::format(
            "{layer}: its heat map's weight read the deleted field {field}, so each point counts 1",
            [("layer", l.name.clone().into()), ("field", removed.clone().into())],
        ));
    }
    let mut size_note = None;
    if l.size_by.as_ref().is_some_and(|b| names_removed(&b.field)) {
        l.size_by = None;
        size_note = Some(NoticeText::format(
            "{layer}: its markers were sized by the deleted field {field}, so they keep their class sizes",
            [("layer", l.name.clone().into()), ("field", removed.clone().into())],
        ));
    }
    // Nor its expressions by feature: one that read the field is removed, and the symbol draws as
    // without it. Judged by the field it read, not by whether its text still parses: a field
    // named like a keyword (`null = 'x'`) would parse again as the keyword, and a name matching
    // another field but for case would read that one. Said once for all of them.
    let by = &mut l.symbol_by;
    let parts = [
        (&mut by.size, "size"),
        (&mut by.fill, "fill colour"),
        (&mut by.stroke, "outline colour"),
        (&mut by.stroke_width, "outline width"),
        (&mut by.angle, "angle"),
        (&mut by.gradient_from, "gradient's first colour"),
        (&mut by.gradient_to, "gradient's last colour"),
    ];
    let mut gone = Vec::new();
    for ((text, part), read) in parts.into_iter().zip(by_read) {
        if read {
            *text = None;
            gone.push(NoticeText::term(part));
        }
    }
    let by_note = (!gone.is_empty()).then(|| {
        let key = if gone.len() == 1 {
            "{layer}: its symbol's {parts} expression read the deleted field {field}, so it is removed"
        } else {
            "{layer}: its symbol's {parts} expressions read the deleted field {field}, so they are removed"
        };
        NoticeText::format(key, [("layer", l.name.clone().into()), ("parts", and_text(gone)), ("field", removed.clone().into())])
    });
    let plain = |note: Option<String>| note.map(NoticeText::from);
    for note in [
        extrusion_note,
        rotation_note,
        heat_note,
        size_note,
        by_note,
        label_note,
        clause_note,
        plain(restart_note),
        moved_note,
        design_note,
    ]
    .into_iter()
    .flatten()
    {
        s.notify_text(note, false);
    }
    if let Some(note) = priority_note {
        s.notify_loss(rustgis_data::loss::LossCode::DroppedLabelPriority, note);
    }
    if let Some(note) = lines_note {
        s.notify_loss(rustgis_data::loss::LossCode::DroppedCalloutLine, note);
    }
    // Nor the map's relationships that read the field as a key at either end (#5413): removed,
    // with one coded loss notice naming them, the layers they linked, and the field.
    if relationships_read.iter().any(|&used| used) {
        let rels = &mut s.map_mut().editing.relationships;
        let mut kept = Vec::with_capacity(rels.len());
        let mut rels_gone = Vec::new();
        for (rel, used) in std::mem::take(rels).into_iter().zip(relationships_read) {
            if used {
                rels_gone.push(NoticeText::format(
                    "{name} ({origin} – {destination})",
                    [("name", rel.name.into()), ("origin", rel.origin.into()), ("destination", rel.destination.into())],
                ));
            } else {
                kept.push(rel);
            }
        }
        *rels = kept;
        if !rels_gone.is_empty() {
            let key = if rels_gone.len() == 1 {
                "{relationships}: it used the deleted field {field} as a key, so it is removed"
            } else {
                "{relationships}: they used the deleted field {field} as a key, so they are removed"
            };
            let list =
                if rels_gone.len() <= crate::notice_text::LIST_NAMED { and_text(rels_gone) } else { NoticeText::list_capped(rels_gone) };
            s.notify_loss(
                LossCode::DroppedReference,
                NoticeText::format(key, [("relationships", list), ("field", removed.clone().into())]),
            );
        }
    }
    if let Some(note) = diagram_note {
        s.notify(note, false);
    }
    if let Some(name) = single {
        s.notify(format!("{name}: its classes read the deleted field {removed}, so it is drawn with a single symbol"), false);
    }
    // Nor the terrain's water, when its levels came from the field (#1915): its lakes go back to
    // their shores' lowest heights, said.
    let layer_name = s.map().layer(id).map(|l| l.name.clone()).unwrap_or_default();
    if let Some(w) = s.map_mut().view.terrain.as_mut().and_then(|t| t.water.as_mut())
        && w.layer.eq_ignore_ascii_case(&layer_name)
        && w.level.as_deref().is_some_and(names_removed)
    {
        w.level = None;
        s.notify(
            format!("Water: its levels came from the deleted field {removed}, so its lakes lie at their shores' lowest heights"),
            false,
        );
    }
    // Nor a block's walls, when the depths of that water came from the field (#2317): the block's
    // depth for all of it if it has one, else its bed where it has heights (#2434), else no water
    // in the walls, said.
    if let Some(t) = s.map_mut().view.terrain.as_mut()
        && t.water.as_ref().is_some_and(|w| w.layer.eq_ignore_ascii_case(&layer_name))
        && let Some(b) = t.block.as_mut()
        && let Some(bw) = b.water.as_mut()
        && bw.field.as_deref().is_some_and(names_removed)
    {
        let note = match (bw.depth, bw.bed.clone()) {
            (Some(d), Some(bed)) => {
                bw.field = None;
                format!(
                    "Block: its water's depths came from the deleted field {removed}, so its walls show the bed '{bed}' where it has heights and the water {d} m deep elsewhere"
                )
            }
            (Some(d), None) => {
                bw.field = None;
                format!("Block: its water's depths came from the deleted field {removed}, so its walls show all of it {d} m deep")
            }
            (None, Some(bed)) => {
                bw.field = None;
                format!(
                    "Block: its water's depths came from the deleted field {removed}, so its walls show water only where the bed '{bed}' has heights"
                )
            }
            (None, None) => {
                b.water = None;
                format!("Block: its water's depths came from the deleted field {removed}, so its walls show no water")
            }
        };
        s.notify(note, false);
    }
    if let Some(note) = rules_note {
        s.notify(note, false);
    }
    // Nor the reports on the layer, when a twin is left that they would go on to read: what they
    // named the deleted field by goes, said once a report (#1955). Only a report that reads this
    // layer ([`super::report::names_layer`]); one whose layer name another map has too may be
    // meant for that layer, which still has the field: kept as it is, and said.
    if twin_left {
        let mut report_notes = Vec::new();
        let reads: Vec<(bool, bool)> = s
            .project
            .reports
            .iter()
            .map(|r| (super::report::names_layer(s, &r.layer, id), super::report::named_elsewhere(s, &r.layer)))
            .collect();
        for (r, (ours, elsewhere)) in s.project.reports.iter_mut().zip(reads) {
            if !ours {
                continue;
            }
            if elsewhere {
                let names = r.fields.iter().chain(&r.groups).chain(r.stats.iter().map(|x| &x.field)).any(|f| names_removed(f))
                    || [&r.sort, &r.picture_field, &r.attachments_field].into_iter().any(|f| f.as_deref().is_some_and(names_removed))
                    || r.chart.as_ref().is_some_and(|c| names_removed(&c.category) || c.value.as_deref().is_some_and(names_removed));
                if names {
                    report_notes.push(NoticeText::format(
                        "{report}: it names the deleted field {field}, which on this map it would read as its twin; another map has a layer named {layer} too, so the report is kept as it is",
                        [("report", r.name.clone().into()), ("field", removed.clone().into()), ("layer", r.layer.clone().into())],
                    ));
                }
                continue;
            }
            let mut gone = Vec::new();
            let (fields, groups, stats) = (r.fields.len(), r.groups.len(), r.stats.len());
            r.fields.retain(|f| !names_removed(f));
            r.groups.retain(|f| !names_removed(f));
            r.stats.retain(|x| !names_removed(&x.field));
            for (before, after, one, many) in [
                (fields, r.fields.len(), "a field", "{count} fields"),
                (groups, r.groups.len(), "a group", "{count} groups"),
                (stats, r.stats.len(), "a statistic", "{count} statistics"),
            ] {
                match before.saturating_sub(after) {
                    0 => {}
                    1 => gone.push(NoticeText::term(one)),
                    n => gone.push(NoticeText::format(many, [("count", n.to_string().into())])),
                }
            }
            for (slot, what) in [
                (&mut r.sort, "its sort"),
                (&mut r.picture_field, "its picture field"),
                (&mut r.attachments_field, "its attachments field"),
            ] {
                if slot.as_deref().is_some_and(names_removed) {
                    *slot = None;
                    gone.push(NoticeText::term(what));
                }
            }
            if r.chart.as_ref().is_some_and(|c| names_removed(&c.category) || c.value.as_deref().is_some_and(names_removed)) {
                r.chart = None;
                gone.push(NoticeText::term("its chart"));
            }
            if !gone.is_empty() {
                report_notes.push(NoticeText::format(
                    "{report}: it named the deleted field {field} in {parts}, so they are removed",
                    [("report", r.name.clone().into()), ("field", removed.clone().into()), ("parts", and_text(gone))],
                ));
            }
        }
        for note in report_notes {
            s.notify_text(note, false);
        }
    }
    Ok(json!({"rulesRemoved": removed_rules}))
}

/// Translatable list: `a`, `a and b`, `a, b and c`.
fn and_text(mut parts: Vec<NoticeText>) -> NoticeText {
    match parts.pop() {
        None => String::new().into(),
        Some(last) if parts.is_empty() => last,
        Some(last) => NoticeText::format("{rest} and {last}", [("rest", NoticeText::list(parts)), ("last", last)]),
    }
}

/// Joins independently translatable phrases with `; `, naming at most 5 and counting the rest
/// so a layer with many label classes stays bounded in recursion depth.
fn semi_text(items: impl IntoIterator<Item = NoticeText>) -> NoticeText {
    const CAP: usize = 5;
    let items: Vec<NoticeText> = items.into_iter().collect();
    let total = items.len();
    let list = items
        .into_iter()
        .take(CAP)
        .reduce(|acc, item| NoticeText::format("{a}; {b}", [("a", acc), ("b", item)]))
        .unwrap_or_else(|| String::new().into());
    match total.saturating_sub(CAP) {
        0 => list,
        more => NoticeText::format("{list}; {count} more", [("list", list), ("count", more.to_string().into())]),
    }
}

pub(crate) type TableHandler = fn(&mut Session, &Json) -> CmdResult;

fn table_edit(command: &str) -> Option<(&'static str, &'static str, TableHandler)> {
    let spec = super::spec(command)?;
    let OffTheWindow::TableEdit { name, handler, .. } = spec.off_the_window else { return None };
    Some((spec.id, name, handler))
}

/// The registered command and progress label for a table write. Layer invocations keep their
/// existing path except Add Field and date conversion, which also prepare loaded layer rows.
pub fn table_edit_in_background(command: &str) -> Option<(&'static str, &'static str)> {
    table_edit(command).map(|(id, name, _)| (id, name))
}

/// One table edit's input and completed result. Shared rows let landing detect concurrent edits
/// without scanning them. Only fields and rows are installed; unrelated table metadata is kept.
struct TableEdit {
    opened: u64,
    id: u32,
    input: Dataset,
    result: Result<(Dataset, Json, Vec<crate::Notice>), String>,
}

#[cfg(not(target_arch = "wasm32"))]
/// A table-write line recorded by a script worker for that same line to consume on landing.
pub(crate) struct ScriptTableEdit {
    command: String,
    params: Json,
    edit: TableEdit,
}

#[cfg(not(target_arch = "wasm32"))]
/// Records a table line's actual rows and notices on the worker, or invokes the live line with
/// those rows prepared. A missing or mismatched result is refused, never recomputed on the frame.
/// The caller still authorizes and invokes the original operation under the live script owner.
pub(crate) fn script_table(
    s: &mut Session,
    command: &str,
    p: &Json,
    prepared: bool,
    run: impl FnOnce(&mut Session) -> CmdResult,
) -> CmdResult {
    use super::gp::{Ahead, RanAhead};
    if prepared {
        let next = match &mut s.tools_ahead {
            Some(Ahead::Taking(ran, _, _, _)) => ran.pop_front(),
            _ => None,
        };
        let Some(RanAhead::Table(next)) = next else {
            // The worker can fail to resolve the table before it records an edit.
            // Diagnose a missing target here without invoking the write on the frame.
            target(s, p)?;
            return Err("the script's table input changed: run the script again".into());
        };
        let ScriptTableEdit { command: given, params, edit } = *next;
        if given != command || params != *p {
            return Err("the script's table command changed: run the script again".into());
        }
        return super::reads::taking(s, command, edit, run);
    }
    if !matches!(s.tools_ahead, Some(Ahead::Recording(_))) {
        return run(s);
    }
    rustgis_data::progress::begin(0);
    rustgis_data::progress::check().map_err(|e| e.to_string())?;
    let Target::Table(i) = target(s, p)? else { return run(s) };
    let table = s.project.tables.get(i).ok_or("no such table")?;
    let (opened, id, input, mark) = (s.opened, table.id, table.dataset.clone(), s.notice_mark());
    let given = s.losses_given().to_vec();
    let answer = run(s).and_then(|answer| {
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        Ok(answer)
    });
    let result = answer.clone().and_then(|answer| {
        let output = s.project.table(id).ok_or("no such table")?.dataset.clone();
        Ok((output, answer, s.said_since(mark, &given, command.to_string().into())))
    });
    if let Some(Ahead::Recording(ran)) = &mut s.tools_ahead {
        ran.push(RanAhead::Table(Box::new(ScriptTableEdit {
            command: command.into(),
            params: p.clone(),
            edit: TableEdit { opened, id, input, result },
        })));
    }
    answer
}

pub(super) fn prepare_table_edit(s: &mut Session, p: &Json, ctx: super::reads::ReadContext) -> Result<super::reads::Preparation, String> {
    table_ahead(s, ctx.command, p).map(Into::into)
}

/// Prepares a pure table write after admission, with no caller state on the worker except the
/// table and editing flag. Cancel is checked between rows and before/after the handler. The
/// shared row storage's first copy and one expression evaluation cannot be interrupted.
pub(crate) fn table_ahead(s: &Session, command: &str, p: &Json) -> Result<Option<super::reads::ReadWork>, String> {
    let Target::Table(i) = target(s, p)? else {
        return if matches!(command, "edit.convertField" | "edit.addField") {
            layer_schema_ahead(s, command, p).map(Some)
        } else {
            Ok(None)
        };
    };
    let (_, name, handler) = table_edit(command).ok_or("not a table edit")?;
    let table = s.project.tables.get(i).ok_or("no such table")?.clone();
    let (opened, id, input, p, editing) = (s.opened, table.id, table.dataset.clone(), p.clone(), s.map().editing.settings.enabled);
    Ok(Some(super::reads::ahead(name, command.into(), move || {
        let result = (|| {
            rustgis_data::progress::begin(0);
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
            let mut project = crate::Project::default();
            project.tables.push(table);
            let mut copy = Session::new(project);
            copy.map_mut().editing.settings.enabled = editing;
            let answer = handler(&mut copy, &p)?;
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
            let said = copy.take_said(crate::notice_text::NoticeText::term(name));
            let output = copy.project.tables.into_iter().next().ok_or("no such table")?.dataset;
            Ok((output, answer, said))
        })();
        TableEdit { opened, id, input, result }
    })))
}

/// Prepared result of a layer field edit, including an optional worker-computed scaled diagram
/// range `(remaining_fields, (min, max))` for `edit.convertField`.
type LayerSchemaOutput = (Dataset, Json, Vec<crate::Notice>, Option<(Vec<String>, (f64, f64))>);

/// A layer field edit installs only its rows and fields, after checking its identity and schema.
struct LayerSchema {
    opened: u64,
    id: u32,
    instance: u64,
    input: Dataset,
    result: Result<LayerSchemaOutput, String>,
}

/// Captures shared rows only; the worker uses an isolated table session. Layer schema
/// consumers are checked before capture and again at landing, without cloning edit archives.
fn layer_schema_ahead(s: &Session, command: &str, p: &Json) -> Result<super::reads::ReadWork, String> {
    let id = s.layer_id(p)?;
    let layer = s.map().layer(id).ok_or("no layer")?;
    let diagram_after = if command == "edit.convertField" {
        let fi = field_of(s, Target::Layer(id), ps(p, "field").ok_or("field is required")?)?;
        let ty = parse_convert_field_type(p)?;
        check_layer_dates(s, id, fi, ty)?;
        scaled_diagram_after_converting(layer, &layer.dataset, fi)
    } else {
        None
    };
    let (command, name, handler) = table_edit(command).ok_or("not a field edit")?;
    let (opened, instance, input) = (s.opened, layer.instance_id(), layer.dataset.clone());
    let (dataset, mut p) = (input.clone(), p.clone());
    Ok(super::reads::ahead(name, command.into(), move || {
        let result = (|| {
            rustgis_data::progress::begin(0);
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
            let mut copy = Session::new(crate::Project::default());
            let table = copy.project.put_table(dataset);
            p.as_object_mut().ok_or("parameters must be an object")?.remove("layer");
            p["table"] = json!(table);
            let answer = handler(&mut copy, &p)?;
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
            let output = copy.project.table(table).ok_or("no table")?.dataset.clone();
            let diagram_range = diagram_after
                .map(|dg| {
                    let range = super::diagram::sum_range_checked(&dg, &output)?;
                    let fields: Vec<String> = dg.categories.into_iter().map(|c| c.field).collect();
                    Ok::<_, String>((fields, range))
                })
                .transpose()?;
            Ok((output, answer, copy.take_said(crate::notice_text::NoticeText::term(name)), diagram_range))
        })();
        LayerSchema { opened, id, instance, input, result }
    }))
}

/// Rejects stale worker output and rechecks current design constraints before installing one
/// field edit as one undo step. Changes to unrelated map properties remain in place.
fn land_layer_schema(s: &mut Session, p: &Json, command: &str) -> Option<CmdResult> {
    let ahead = super::reads::take::<LayerSchema>(s, command)?;
    Some((|| {
        let id = s.layer_id(p)?;
        let layer = s.map().layer(id).ok_or("no layer")?;
        if s.opened != ahead.opened
            || id != ahead.id
            || layer.instance_id() != ahead.instance
            || layer.dataset.fields != ahead.input.fields
            || !layer.dataset.features.shares(&ahead.input.features)
        {
            return Err(if command == "edit.convertField" {
                "the layer changed while it was converted: run the conversion again"
            } else {
                "the layer changed while its field was added: run Add Field again"
            }
            .into());
        }
        let (output, answer, notices, diagram_range) = ahead.result?;
        let converted = if command == "edit.convertField" {
            let fi = field_of(s, Target::Layer(id), ps(p, "field").ok_or("field is required")?)?;
            let ty = output.fields.get(fi).ok_or("no field")?.ty;
            let name = check_layer_dates(s, id, fi, ty)?;
            Some((fi, name))
        } else {
            None
        };
        let layer = s.map_mut().layer_mut(id).ok_or("no layer")?;
        let precomputed_range = match converted {
            Some((fi, _)) => {
                if let Some(remaining) = scaled_diagram_after_converting(layer, &layer.dataset, fi) {
                    let remaining_fields: Vec<&str> = remaining.categories.iter().map(|c| c.field.as_str()).collect();
                    match &diagram_range {
                        Some((computed_fields, range)) if computed_fields.iter().map(String::as_str).eq(remaining_fields) => Some(*range),
                        _ => return Err("the layer changed while it was converted: run the conversion again".into()),
                    }
                } else {
                    None
                }
            }
            None => None,
        };
        let before = converted
            .as_ref()
            .map(|_| rustgis_data::Dataset::new(layer.dataset.name.clone(), layer.dataset.geometry_type, layer.dataset.fields.clone()));
        (layer.dataset.fields, layer.dataset.features) = (output.fields, output.features);
        let ref_notes = match (converted, before) {
            (Some((fi, name)), Some(before)) => clean_converted_field_refs(layer, &before, fi, &name, precomputed_range),
            _ => Vec::new(),
        };
        // Each with its code, as a table's edit lands.
        for notice in notices {
            s.relay_notice(notice);
        }
        for note in ref_notes {
            s.notify_loss(LossCode::ChangedRepaired, note);
        }
        Ok(answer)
    })())
}

/// Installs only this command's prepared table edit, rejecting changed input instead of doing
/// the work on the frame. The ordinary command transaction supplies history and one undo step.
fn land_table_edit(s: &mut Session, p: &Json, command: &str) -> Option<CmdResult> {
    let ahead = super::reads::take::<TableEdit>(s, command)?;
    Some((|| {
        let Target::Table(i) = target(s, p)? else { return Err("the edit no longer names a table".into()) };
        let table = s.project.tables.get_mut(i).ok_or("no such table")?;
        if ahead.opened != s.opened
            || ahead.id != table.id
            || !ahead.input.features.shares(&table.dataset.features)
            || ahead.input.fields != table.dataset.fields
        {
            return Err("the table changed while it was edited: run the edit again".into());
        }
        let (output, answer, notices) = ahead.result?;
        // Recheck against the live table's definition query in case one was set while the worker ran.
        if command == "edit.deleteField" {
            let fi = field_in(&table.dataset.fields, ps(p, "field").ok_or("field is required")?)?.ok_or("no such field")?;
            check_table_delete_field(table, fi)?;
        } else if command == "edit.convertField" {
            let fi = field_in(&table.dataset.fields, ps(p, "field").ok_or("field is required")?)?.ok_or("no such field")?;
            let ty = output.fields.get(fi).ok_or("no field")?.ty;
            check_table_dates(table, fi, ty)?;
        }
        let old_len = ahead.input.features.len();
        (table.dataset.fields, table.dataset.features) = (output.fields, output.features);
        // Rows that went take their place in the selection with them, as when the call runs live.
        if command == "edit.delete"
            && let Some(Json::Array(rows)) = p.get("rows")
            && let Ok(runs) = delete_runs(rows, old_len)
        {
            follow_deleted_rows(&mut table.selection, &runs);
        }
        for notice in notices {
            s.relay_notice(notice);
        }
        Ok(answer)
    })())
}

/// Evaluates and writes a table on its worker, checking Cancel between rows. An expression's
/// evaluation on one row and the shared row storage's first copy cannot be interrupted;
/// cancellation never installs partial output. Writes field `fi`.
fn calculate_table(input: &Dataset, fi: usize, p: &Json) -> Result<(Dataset, WriteLosses, usize), String> {
    let ty = input.fields.get(fi).map(|f| f.ty).ok_or("no field")?;
    let expr = ps(p, "expression")
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .ok_or_else(|| super::required_parameter(p, "expression", "expression is required (non-empty text)"))?;
    let calc = Calculation::parse(expr, input)?;
    let rows: Vec<usize> = match p.get("rows") {
        None | Some(Json::Null) => (0..input.features.len()).collect(),
        Some(Json::Array(rows)) => {
            if rows.len() > table_delete_run_limit() {
                return Err("too many separate row ranges: calculate in smaller groups; nothing was calculated".into());
            }
            row_runs(rows, input.features.len(), "nothing was calculated")?.into_iter().flat_map(|(first, last)| first..=last).collect()
        }
        Some(other) => {
            return Err(format!("rows is a list of row numbers and [first, last] runs, such as [0, 3, [5, 9]], not {other}"));
        }
    };
    let n = rows.len();
    let (out, mut losses) = evaluate(&calc, input, rows, ty)?;
    let mut result = input.clone();
    rustgis_data::progress::begin(out.len());
    for (r, v) in out {
        rustgis_data::progress::step(1).map_err(|e| e.to_string())?;
        if result.features.set_value(r, fi, v).is_none() {
            losses.unwritten(r);
        }
    }
    result.features.pack_column(fi);
    Ok((result, losses, n))
}

/// Estimate a fixed-width layer calculation with bounded scratch and no binding copies.
pub(crate) fn layer_calculation_bytes(
    layer: &rustgis_map::Layer,
    p: &Json,
    budget: &mut crate::undo_memory::Budget,
    below: u64,
) -> rustgis_data::Result<Option<u64>> {
    if layer.edit_versions().is_some() || layer.time.is_some() {
        return Ok(None);
    }
    let ds = &layer.dataset;
    let Some(field) = ps(p, "field").and_then(|name| field_in(&ds.fields, name).ok().flatten()) else { return Ok(None) };
    if ds.fields.get(field).is_none_or(|field| field.ty == FieldType::Text) {
        return Ok(None);
    }
    let n = if layer.selection.is_empty() { ds.features.len() } else { layer.selection.len() };
    let buffer = |item: usize| crate::undo_memory::block(n.saturating_mul(item));
    let rows = buffer(size_of::<usize>());
    let results = buffer(size_of::<(usize, Value)>());
    let changes = buffer(size_of::<super::design::Change<super::design::Before>>());
    let result_buffers = rows.saturating_add(results);
    let write_buffers = changes.saturating_add(results.max(rows));
    if (result_buffers.max(write_buffers) as u64) >= below {
        return Ok(None);
    }
    // The initial row indexes are consumed by evaluate. Layer rules collect their own after
    // the result buffer is gone; the larger of the two can overlap the column and changes.
    let column = ds.features.column_write_bytes(field, |piece| budget.piece_bytes(&piece));
    let write_peak = column.saturating_add(write_buffers);
    let Some(expression) = ps(p, "expression").filter(|_| (write_peak as u64) < below) else {
        return Ok(None);
    };
    // Scan the expression's inputs only while a smaller estimate can still fit.
    let scratch_limit = below.saturating_sub(result_buffers as u64);
    let Some(scratch) = calculation_scratch(ds, expression.trim(), scratch_limit)? else {
        return Ok(None);
    };
    Ok(Some(write_peak.max(result_buffers.saturating_add(scratch)) as u64))
}

/// Check the expression tree without running the area validation pass. The evaluator borrows or
/// copies fixed-width values. Measurements process one geometry at a time.
fn calculation_scratch(ds: &Dataset, text: &str, below: u64) -> rustgis_data::Result<Option<usize>> {
    use rustgis_data::query::{Expr, Var, parse_fields};

    // Limit full column scans on the thread admitting the calculation.
    const MAX_NUMERIC_FIELDS: usize = 4;

    fn numeric(e: &Expr, fields: &mut std::collections::BTreeSet<usize>, measure: &mut Option<rustgis_data::Measure>) -> bool {
        match e {
            Expr::Lit(Value::Null | Value::Int(_) | Value::Float(_) | Value::Bool(_)) => true,
            Expr::Field(field) => {
                fields.insert(*field);
                fields.len() <= MAX_NUMERIC_FIELDS
            }
            Expr::Var(Var::RowNumber | Var::Id) => true,
            Expr::Var(Var::Measure(kind, _)) => {
                if *kind == rustgis_data::Measure::Area || measure.is_none() {
                    *measure = Some(*kind);
                }
                true
            }
            Expr::Chain(first, rest) => numeric(first, fields, measure) && rest.iter().all(|(_, e)| numeric(e, fields, measure)),
            _ => false,
        }
    }

    let mut fields = std::collections::BTreeSet::new();
    let mut measure = None;
    // The legacy calculator can interpret these literals as existing fields.
    if ["true", "false", "null"].iter().any(|name| ds.field_index(name).is_some())
        || !parse_fields(text, ds).is_ok_and(|e| numeric(&e, &mut fields, &mut measure))
    {
        return Ok(None);
    }
    if measure == Some(rustgis_data::Measure::Area) {
        // If area validation fails, a field literally named "$area" can win in the legacy
        // calculator, as in "$area + 1". Its value can be text. Check whether the legacy
        // calculator can read every operand before granting the reduced estimate.
        let (lhs, _, rhs) = split_op(text);
        if std::iter::once(lhs).chain(rhs).all(|operand| {
            let operand = operand.trim();
            operand.strip_prefix('\'').is_some_and(|quoted| quoted.ends_with('\''))
                || operand.parse::<f64>().is_ok_and(f64::is_finite)
                || Calc::field(ds, operand).is_some()
        }) {
            return Ok(None);
        }
    }
    for field in fields {
        if !ds.fields.get(field).is_some_and(|field| field.ty.is_numeric()) {
            return Ok(None);
        }
        for (i, value) in ds.features.column(field).enumerate() {
            if i.is_multiple_of(1024) {
                rustgis_data::progress::check()?;
            }
            if !matches!(value, rustgis_data::ValueRef::Null | rustgis_data::ValueRef::Int(_) | rustgis_data::ValueRef::Float(_)) {
                return Ok(None);
            }
        }
    }
    let mut scratch = 0;
    if measure.is_some() {
        let reproject = ds.coord_crs() != rustgis_data::raster::Crs::LonLat;
        for (i, row) in ds.features.rows().enumerate() {
            if i.is_multiple_of(1024) {
                rustgis_data::progress::check()?;
            }
            if let Some(geometry) = row.geometry() {
                scratch = scratch.max(geometry.wgs84_measure_scratch_bytes(reproject)?);
                if scratch as u64 >= below {
                    return Ok(None);
                }
            }
        }
    }
    Ok(Some(scratch))
}

/// Sets a field from an expression, on a layer's selected rows or all of them. A standalone
/// table uses explicit `rows`, or all rows when `rows` is absent or null. Desktop table
/// calculations use the read worker with progress and Cancel; landing refuses changed input
/// instead of recalculating on the frame. Layer edits retain the existing synchronous path so
/// their editing rules and per-feature undo changes run together.
fn calculate_field(s: &mut Session, p: &Json) -> CmdResult {
    if let Some(result) = land_table_edit(s, p, "edit.calculateField") {
        return result;
    }
    let t = write_target(s, p)?;
    let field = ps(p, "field").ok_or_else(|| super::required_parameter(p, "field", "field is required (text)"))?;
    let fi = field_in(&data(s, t)?.fields, field)?
        .ok_or_else(|| ErrorCode::FieldNotFound.message(format!("no field named '{field}'; use Add Field (edit.addField) first")))?;
    let expr = ps(p, "expression")
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .ok_or_else(|| super::required_parameter(p, "expression", "expression is required (non-empty text)"))?
        .to_string();
    if matches!(t, Target::Layer(_)) && p.get("rows").is_some_and(|rows| !rows.is_null()) {
        return Err("rows are calculated in a standalone table (\"table\"); a layer's selected features are calculated without rows".into());
    }
    let id = match t {
        Target::Layer(id) => id,
        Target::Table(i) => {
            editing_on(s)?;
            let table = s.project.tables.get(i).ok_or("no such table")?;
            let (ty, field) = table.dataset.fields.get(fi).map(|f| (f.ty, f.name.clone())).ok_or("no field")?;
            let (result, losses, n) = calculate_table(&table.dataset, fi, p)?;
            data_mut(s, t)?.features = result.features;
            calculation_notices(s, &field, ty, &losses);
            return Ok(json!({"rows": n}));
        }
    };
    let l = s.map_mut().layer_mut(id).ok_or("no layer")?;
    let ty = l.dataset.fields.get(fi).map(|f| f.ty).ok_or("no field")?;
    let calc = Calculation::parse(&expr, &l.dataset)?;
    let rows: Vec<usize> = if l.selection.is_empty() { (0..l.dataset.features.len()).collect() } else { l.selection.clone() };
    let n = rows.len();
    let (out, mut losses) = evaluate(&calc, &l.dataset, rows, ty)?;
    let mut changes = Vec::with_capacity(out.len());
    let archiving = l.design.archive.is_some();
    for (r, v) in out {
        let Some(row) = l.dataset.features.row(r) else { continue };
        // An archive records each edit's whole immediate preimage, including repeated rows; the
        // other checks need only the cell the edit changed.
        let whole = archiving.then(|| row.to_feature());
        let old = l.dataset.features.set_value(r, fi, v);
        // A row without the field's cell is left as it was, said once the edit is kept, and still
        // runs the layer's rules.
        if old.is_none() {
            losses.unwritten(r);
        }
        let before = match (whole, old) {
            (Some(row), _) => super::design::Before::Row(row),
            (None, Some(value)) => super::design::Before::Cell { field: fi, value },
            // The missing cell reads as null before and after: no copy of the row.
            (None, None) => super::design::Before::Cell { field: fi, value: Value::Null },
        };
        changes.push(super::design::Change { before: Some(before), row: Some(r) });
    }
    super::design::apply_with(s, id, changes, false)?;
    // Written cell by cell, a new field's chunks and packed text stay as values; stored again as
    // read columns are, they keep half or less. One pass over the column, without Cancel.
    if let Some(l) = s.map_mut().layer_mut(id) {
        l.dataset.features.pack_column(fi);
    }
    let field = s.map().layer(id).and_then(|l| l.dataset.fields.get(fi)).map(|f| f.name.clone()).unwrap_or_default();
    calculation_notices(s, &field, ty, &losses);
    if let (Calculation::Expr(expr), Some(layer)) = (&calc, s.map().layer(id))
        && layer.dataset.geometry_type == GeometryType::Polyline
        && let Some(unit) = rustgis_data::query::counted_unit(expr)
    {
        say_counted_unit(s, unit);
    }
    Ok(json!({"rows": n}))
}

/// Says that a line layer's `length('km')` wrote a count of letters: the result is kept, as the
/// expression language reads it (#6318).
pub(super) fn say_counted_unit(s: &mut Session, unit: &str) {
    s.notify_text(
        NoticeText::format("length counts characters; line_length('{unit}') measures the line", [("unit", unit.to_string().into())]),
        false,
    );
}

/// `calc` on `rows` of `ds`, each result as a `ty` field holds it: the rows' new values, and what
/// writing them loses ([`WriteLosses`]).
fn evaluate(calc: &Calculation, ds: &Dataset, rows: Vec<usize>, ty: FieldType) -> Result<(Vec<(usize, Value)>, WriteLosses), String> {
    let mut out = Vec::with_capacity(rows.len());
    let mut losses = WriteLosses::default();
    rustgis_data::progress::begin(rows.len());
    for r in rows {
        rustgis_data::progress::step(1).map_err(|e| e.to_string())?;
        out.push((r, losses.write(r, calc.eval_or_fault(ds, r), ty)));
    }
    Ok((out, losses))
}

/// Says what Calculate Field's results lost in `field` ([`evaluate`]), even when a calculation
/// rule writes the field afterwards: the rule may read the cut value, and says what it cuts itself.
fn calculation_notices(s: &mut Session, field: &str, ty: FieldType, losses: &WriteLosses) {
    for (code, notice) in losses.notices(NoticeText::term("Calculate Field"), field, ty) {
        s.notify_loss(code, notice);
    }
}

/// Whether Calculate Field reads `expr` (the error is the expression language's).
pub fn check_calculation(expr: &str, ds: &rustgis_data::Dataset) -> Result<(), String> {
    read_calculation(expr, ds).map(|_| ())
}

/// A Calculate Field expression that reads, for a dialog to keep between frames
/// ([`read_calculation`]).
pub struct CheckedCalculation(Calculation);

/// Reads `expr` as Calculate Field does. One with an area looks at every geometry of `ds` (without
/// Cancel), and is refused when one's can't be measured: what it gives holds while `ds` has the
/// same fields, rows and coordinate system.
pub fn read_calculation(expr: &str, ds: &rustgis_data::Dataset) -> Result<CheckedCalculation, String> {
    Calculation::parse(expr, ds).map(CheckedCalculation)
}

/// One row of a Calculate Field preview: the value the field would hold, what writing it loses,
/// the kind the run's notices count, and the layer's check that would refuse the edit (#2837).
/// A calculation rule that writes the field overwrites the expression's result on the run, so the
/// value is the last such rule's result, as the field holds it, with what that write loses (#2884).
#[derive(Clone, Debug, PartialEq)]
pub struct CalculationPreview {
    pub row: usize,
    pub value: Value,
    pub lost: Option<PreviewLoss>,
    /// What the run would refuse the edit with, when the layer's checks refuse this row: its
    /// error, word for word, for the checks the preview runs. An edit whose area reads are
    /// ambiguous is refused before them, with that error instead, which the preview doesn't give.
    pub refused: Option<String>,
}

/// What Calculate Field would write with `expr` into field `field` of `rows` (rows past the end
/// left out), parsed once as [`check_calculation`] reads it: the error is the same. With a
/// layer's `design`, each row is run as an edit runs it (`apply_with`, in `design`) on a copy of
/// that row alone, its value written, which reads `@row_number` as the layer's row: the layer's
/// calculation rules first, in order, so a rule that writes `field` gives the value and what
/// writing it loses (the later of two rules wins; what Calculate's own result lost, which the run
/// says in its notices, isn't shown then), then each row says which of its domains, allowed
/// combinations and constraint rules would refuse it. The copy holds that row alone, with the
/// layer's fields and coordinate system: nothing else of the layer is copied. Not previewed: an
/// edit refused because an area it reads is ambiguous, which needs the whole edit's geometry, and
/// a rule that no longer reads, which the run skips and says.
pub fn preview_calculation(
    expr: &str,
    ds: &rustgis_data::Dataset,
    field: usize,
    rows: &[usize],
    design: Option<&rustgis_map::design::Design>,
) -> Result<Vec<CalculationPreview>, String> {
    preview_checked(&read_calculation(expr, ds)?, ds, field, rows, design)
}

/// [`preview_calculation`] for an expression already read against `ds` as it is now.
pub fn preview_checked(
    CheckedCalculation(calc): &CheckedCalculation,
    ds: &rustgis_data::Dataset,
    field: usize,
    rows: &[usize],
    design: Option<&rustgis_map::design::Design>,
) -> Result<Vec<CalculationPreview>, String> {
    use rustgis_map::design::RuleKind;
    let ty = ds.fields.get(field).map(|f| f.ty).ok_or("no field")?;
    // The dialog asks every frame, so the one-row copy and the rules are skipped unless they
    // change the answer: the layer has a check (a domain, an allowed combination or a constraint
    // rule, which any calculation rule's result may feed), or a calculation rule writes `field`.
    // A layer with only calculation rules on other fields gets the expression's value, as it
    // would from running them.
    let ruled = design.filter(|d| {
        !d.domains.is_empty()
            || !d.contingent.is_empty()
            || d.rules.iter().any(|r| match r.kind {
                RuleKind::Constraint => true,
                RuleKind::Calculation => ds.field_index(&r.field) == Some(field),
            })
    });
    // The layer's fields, which its rules are read against, and its constraint rules.
    let prepared = ruled.map(|d| {
        let metadata = rustgis_data::Dataset::new(ds.name.clone(), ds.geometry_type, ds.fields.clone());
        // Those that no longer read are said by the edit itself, not by this preview.
        let (constraints, _) = super::design::constraint_rules(d, &metadata);
        (d, metadata, constraints)
    });
    // What the layer's rules leave in `field` of `row` with `value` written (the value and what
    // the last rule writing it lost, when one does), and what its checks would refuse the edit with.
    let ruled_row = |row: usize, value: &Value| {
        let (d, metadata, constraints) = prepared.as_ref()?;
        let before = ds.features.row(row)?.to_feature();
        // Shares the layer's rows (an `Arc`) until `one.features` is replaced on the next line, so
        // no row of the layer is copied: keep that replacement before any change to `one`.
        let mut one = ds.clone();
        one.features = vec![before.clone()].into();
        one.features.set_value(0, field, value.clone());
        let (cuts, _) = super::design::calculation_rules(d, &mut one, metadata, &[0], row);
        let written = cuts.iter().rfind(|(_, name, ..)| ds.field_index(name) == Some(field)).map(|(.., losses, _)| losses.previewed());
        let refusal = super::design::refusal(d, &one, constraints, 0, Some(&super::design::Was::Row(before.as_row())), row);
        Some((written.map(|lost| (one.value(0, field).to_value(), lost)), refusal))
    };
    Ok(rows
        .iter()
        .filter(|r| **r < ds.features.len())
        .map(|&row| {
            let Held { value, cut, other } = held(calc.eval_or_fault(ds, row), ty);
            let (written, refused) = ruled_row(row, &value).unwrap_or((None, None));
            // The error is why the value is null; a cut alone says what it took.
            let own = other.or(cut).and_then(Loss::previewed);
            // A rule's write replaces the expression's: its value, and what it lost.
            let (value, lost) = written.unwrap_or((value, own));
            CalculationPreview { row, value, lost, refused }
        })
        .collect())
}

/// A Calculate Field expression: the expression language, or, for text it doesn't read, the
/// earlier calculator's `a op b` (whose bare field names may hold spaces: `Pop Est * 2`).
pub(crate) enum Calculation {
    Expr(rustgis_data::query::Expr),
    Calc(Calc),
}

impl Calculation {
    /// Parses `expr`; when neither reads it, the error is the expression language's.
    pub(crate) fn parse(expr: &str, ds: &rustgis_data::Dataset) -> Result<Calculation, String> {
        // The language's length limit holds for the earlier calculator too, which both routes to it
        // below would otherwise skip: a rule or Calculate Field reads no longer text than a query.
        if expr.chars().count() > rustgis_data::query::MAX_LEN {
            return Err("the expression is too long".into());
        }
        // A field named like a literal was read as the field (`null + 1`), so what the earlier
        // calculator reads with such a field keeps its meaning (quoted text needn't).
        // A date field in arithmetic, which the language refuses, isn't the earlier calculator's
        // to do either.
        let date_field = |c: &Calc| {
            c.op.as_ref()?;
            [Some(&c.a), c.b.as_ref()].into_iter().flatten().find_map(|t| match t {
                Term::Field(i) => ds.fields.get(*i).filter(|f| f.ty.is_temporal()),
                _ => None,
            })
        };
        let named_like_a_literal: Vec<usize> = ["true", "false", "null"].iter().filter_map(|k| ds.field_index(k)).collect();
        if !named_like_a_literal.is_empty()
            && let Ok(c) = Calc::parse(expr, ds)
            && [Some(&c.a), c.b.as_ref()].into_iter().flatten().any(|t| matches!(t, Term::Field(i) if named_like_a_literal.contains(i)))
        {
            // The language would read the name as its literal, so it is refused here, as the
            // language refuses arithmetic on any other date field.
            if let Some(f) = date_field(&c) {
                return Err(format!("'{}' holds dates, and arithmetic on dates isn't supported yet", f.name));
            }
            return Ok(Calculation::Calc(c));
        }
        match rustgis_data::query::parse_with_diagnostics(expr, ds) {
            Ok(e) => Ok(Calculation::Expr(e)),
            Err(err) => match Calc::parse(expr, ds) {
                Ok(c) if date_field(&c).is_some() => Err(err),
                Ok(c) => Ok(Calculation::Calc(c)),
                Err(_) => Err(err),
            },
        }
    }

    /// Whether it reads field `fi` (by its index in the dataset it was parsed against).
    pub(crate) fn reads_field(&self, fi: usize) -> bool {
        match self {
            Calculation::Expr(e) => rustgis_data::query::reads_field(e, fi),
            Calculation::Calc(c) => [Some(&c.a), c.b.as_ref()].into_iter().flatten().any(|t| matches!(t, Term::Field(i) if *i == fi)),
        }
    }

    #[cfg(test)]
    pub(crate) fn eval(&self, ds: &rustgis_data::Dataset, r: usize) -> Value {
        self.eval_or_fault(ds, r).0
    }

    /// Row `r`'s result, with the error that made it null, if one did.
    pub(crate) fn eval_or_fault(&self, ds: &rustgis_data::Dataset, r: usize) -> (Value, Option<rustgis_data::query::Fault>) {
        self.eval_or_fault_at(ds, r, 0)
    }

    /// [`Calculation::eval_or_fault`] for a row with `offset` rows before `ds`'s first in its
    /// layer ([`rustgis_data::query::value_or_fault_at`]). `Calc` reads no row number, so it takes
    /// no offset.
    pub(crate) fn eval_or_fault_at(
        &self,
        ds: &rustgis_data::Dataset,
        r: usize,
        offset: usize,
    ) -> (Value, Option<rustgis_data::query::Fault>) {
        match self {
            Calculation::Expr(e) => rustgis_data::query::value_or_fault_at(e, ds, r, &rustgis_data::query::Env::default(), offset),
            Calculation::Calc(c) => c.eval_or_fault(ds, r),
        }
    }
}

enum Term {
    Num(f64),
    Text(String),
    Field(usize),
}

/// The earlier calculator: `a` or `a op b`.
pub(crate) struct Calc {
    a: Term,
    op: Option<char>,
    b: Option<Term>,
}

impl Calc {
    fn field(ds: &Dataset, name: &str) -> Option<usize> {
        ds.field_index(name.trim_matches('!').trim_matches('"'))
    }

    pub(crate) fn parse(expr: &str, ds: &rustgis_data::Dataset) -> Result<Calc, String> {
        let (lhs, op, rhs) = split_op(expr.trim());
        let term = |t: &str| -> Result<Term, String> {
            let t = t.trim();
            if let Some(q) = t.strip_prefix('\'').and_then(|x| x.strip_suffix('\'')) {
                return Ok(Term::Text(q.to_string()));
            }
            // A number too large to represent isn't one (the expression language's error says so).
            if let Ok(n) = t.parse::<f64>()
                && n.is_finite()
            {
                return Ok(Term::Num(n));
            }
            Self::field(ds, t).map(Term::Field).ok_or_else(|| {
                let name = t.trim_matches('!').trim_matches('"');
                format!("no field named '{name}'")
            })
        };
        Ok(Calc { a: term(lhs)?, op, b: rhs.map(term).transpose()? })
    }

    #[cfg(test)]
    pub(crate) fn eval(&self, ds: &rustgis_data::Dataset, r: usize) -> Value {
        self.eval_or_fault(ds, r).0
    }

    /// Row `r`'s result, with the error that made it null: dividing by zero, or `-`, `*`, `/` on
    /// a value that isn't a number.
    pub(crate) fn eval_or_fault(&self, ds: &rustgis_data::Dataset, r: usize) -> (Value, Option<rustgis_data::query::Fault>) {
        use rustgis_data::query::Fault;
        let get = |t: &Term| -> Value {
            match t {
                Term::Num(n) => Value::Float(*n),
                Term::Text(s) => Value::Text(s.clone()),
                Term::Field(i) => ds.value(r, *i).to_value(),
            }
        };
        // A number result: past the largest number a value holds, it is null, and says why.
        let number = |f: f64| {
            if f.is_finite() {
                (Value::Float(f), None)
            } else {
                (Value::Null, Some(if f.is_nan() { Fault::NotANumber } else { Fault::Overflow }))
            }
        };
        let va = get(&self.a);
        match (&self.b, self.op) {
            (Some(b), Some(op)) => {
                let vb = get(b);
                match (va.as_f64(), vb.as_f64(), op) {
                    (Some(x), Some(y), '+') => number(x + y),
                    (Some(x), Some(y), '-') => number(x - y),
                    (Some(x), Some(y), '*') => number(x * y),
                    (Some(_), Some(0.0), '/') => (Value::Null, Some(Fault::DivisionByZero)),
                    (Some(x), Some(y), '/') => number(x / y),
                    // A stored NaN or infinity isn't text to join.
                    (_, _, '+') if !va.is_null() && !vb.is_null() && !va.is_non_finite() && !vb.is_non_finite() => {
                        (Value::Text(format!("{va}{vb}")), None)
                    }
                    // Empty or `<null>` text is missing to `-`, `*`, `/` (`+` joins it, above).
                    _ if va.is_null() || vb.is_null() || (op != '+' && (va.asks_null() || vb.asks_null())) => (Value::Null, None),
                    // `+` joins text; what it couldn't join is a stored NaN or infinity.
                    (_, _, '+') => (Value::Null, Some(Fault::NotANumber)),
                    _ => (Value::Null, Fault::of_non_number(&va).or(Fault::of_non_number(&vb))),
                }
            }
            _ => (va, None),
        }
    }
}

/// Splits on the first top-level arithmetic operator outside quotes (not a leading minus).
fn split_op(e: &str) -> (&str, Option<char>, Option<&str>) {
    let mut q = false;
    for (i, c) in e.char_indices() {
        if c == '\'' {
            q = !q;
        }
        if !q && i > 0 && matches!(c, '+' | '-' | '*' | '/') {
            let before = e.get(..i).unwrap_or("").trim_end();
            if before.ends_with(['e', 'E']) && before.chars().rev().nth(1).is_some_and(|d| d.is_ascii_digit()) {
                continue;
            }
            return (e.get(..i).unwrap_or(""), Some(c), e.get(i + c.len_utf8()..));
        }
    }
    (e, None, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_data::{Dataset, Field};

    /// #6318: on a line layer `length('km')` counts the letters of "km". The value is kept, and
    /// Calculate Field and Select By Attributes say which function measures the line.
    #[test]
    fn length_of_a_unit_on_a_line_layer_says_line_length() {
        let mut s = Session::new(crate::sample::world_project());
        let mut said = |command: &str, params: Json| {
            let mark = s.notice_mark();
            s.run(command, &params).unwrap();
            s.notices_since(mark).iter().filter(|n| n.text.starts_with("length counts")).map(|n| n.text.clone()).collect::<Vec<_>>()
        };
        let hint = |unit: &str| vec![format!("length counts characters; line_length('{unit}') measures the line")];
        for layer in ["Rivers", "Cities"] {
            said("edit.addField", json!({"layer": layer, "name": "v", "type": "double"}));
        }
        let calculate = |layer: &str, expression: &str| json!({"layer": layer, "field": "v", "expression": expression});
        assert_eq!(said("edit.calculateField", calculate("Rivers", "length('km')")), hint("km"));
        assert_eq!(said("edit.calculateField", calculate("Rivers", "1 + length('mi') * 2")), hint("mi"));
        assert_eq!(said("edit.calculateField", calculate("Rivers", "length('KM')")), hint("km"), "as line_length reads it");
        assert_eq!(said("edit.calculateField", calculate("Rivers", "length('Mi')")), hint("mi"));
        for silent in ["line_length('km')", "length('Paris')", "length(v)", "'length(''km'')'"] {
            assert_eq!(said("edit.calculateField", calculate("Rivers", silent)), Vec::<String>::new(), "{silent}");
        }
        assert_eq!(said("edit.calculateField", calculate("Cities", "length('km')")), Vec::<String>::new(), "not a line layer");
        let select = |layer: &str, clause: &str| json!({"layer": layer, "where": clause});
        assert_eq!(said("select.byAttributes", select("Rivers", "v > length('m')")), hint("m"));
        assert_eq!(said("select.byAttributes", select("Rivers", "v > 0")), Vec::<String>::new());
        assert_eq!(said("select.byAttributes", select("Cities", "v > length('m')")), Vec::<String>::new(), "not a line layer");
    }

    /// A shape from GeoJSON takes the given heights, including in a held system. A redraw also
    /// keeps heights at old vertices where the caller gave no value (#726).
    #[test]
    fn given_heights_are_kept() {
        let mut s = Session::new(crate::Project::default());
        s.run("layer.template", &json!({"template": "polygons", "name": "parcels"})).unwrap();
        s.map_mut().editing.settings.enabled = true;
        let z = |s: &Session, row: usize| {
            let row = s.map().layers[0].dataset.features.get(row).unwrap();
            row.zm().and_then(rustgis_data::Zm::z).map(<[f64]>::to_vec)
        };
        let ring_at = |x: f64, a: Json, b: Json| json!({"type":"Polygon", "coordinates":[[[x,0.0,a], [x+1.0,0.0,a], [x+1.0,1.0,b], [x,1.0,b], [x,0.0,a]]]});
        let ring = |a, b| ring_at(0.0, a, b);
        for held in [None, Some("EPSG:32631")] {
            if let Some(crs) = held {
                let ds = &mut s.map_mut().layers[0].dataset;
                ds.features = Vec::new().into();
                ds.held_in = rustgis_data::raster::Crs::parse(crs).unwrap();
                ds.crs = Some(ds.held_in);
            }
            let mark = s.notice_mark();
            s.run("edit.addFeature", &json!({"layer": "parcels", "geometry": ring(json!(0), json!(8.5))})).unwrap();
            assert_eq!(z(&s, 0), Some(vec![0.0, 0.0, 8.5, 8.5, 0.0]), "{held:?}");
            s.run("edit.setGeometry", &json!({"layer": "parcels", "row": 0, "geometry": ring(json!(2), json!(3))})).unwrap();
            assert_eq!(z(&s, 0), Some(vec![2.0, 2.0, 3.0, 3.0, 2.0]), "{held:?}");
            s.run("edit.undo", &json!({})).unwrap();
            assert_eq!(z(&s, 0), Some(vec![0.0, 0.0, 8.5, 8.5, 0.0]), "{held:?}");
            let lost = |s: &Session, mark| s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedZm)).count();
            assert_eq!(lost(&s, mark), 0, "{held:?}");
            s.run("edit.setGeometry", &json!({"layer": "parcels", "row": 0, "geometry": ring(Json::Null, Json::Null)})).unwrap();
            assert_eq!((z(&s, 0), lost(&s, mark)), (Some(vec![0.0, 0.0, 8.5, 8.5, 0.0]), 0), "{held:?}");
            s.run("edit.setGeometry", &json!({"layer": "parcels", "row": 0, "geometry": ring_at(2.0, Json::Null, Json::Null)})).unwrap();
            assert_eq!((z(&s, 0), lost(&s, mark)), (None, 1), "{held:?}");
        }
    }

    /// A geometry given with values a command can't keep says once that they were dropped, as
    /// `dropped.zm`, counting the vertices that had them: heights or measures for a line that cuts
    /// or reshapes, numbers past the height for a feature's shape. One without them, or an edit
    /// refused, says nothing (#726).
    #[test]
    fn given_values_not_kept_are_said_dropped() {
        let mut s = Session::new(crate::Project::default());
        s.run("layer.template", &json!({"template": "polygons", "name": "parcels"})).unwrap();
        s.map_mut().editing.settings.enabled = true;
        let dropped = |s: &Session, mark| -> Vec<String> {
            s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedZm)).map(|n| n.text.clone()).collect()
        };
        // Each command given `z` on some of its vertices: the square on two (its first and last, a
        // measure after a `null` height), the reshape on two (a height), the cut on one (a
        // measure). A `null` there isn't one.
        let runs = |z: Json| {
            let square =
                json!({"type": "Polygon", "coordinates": [[[0.0, 0.0, null, z], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0], [0.0, 0.0, null, z]]]});
            let bump = json!({"type": "LineString", "coordinates": [[0.5, 0.5], [0.5, -1.0, z], [0.7, -1.0, z], [0.7, 0.5]]});
            let across = json!({"type": "LineString", "coordinates": [[0.4, -2.0], [0.4, 0.5, null, z], [0.4, 2.0]]});
            [
                ("edit.addFeature", json!({"layer": "parcels", "geometry": square}), 2),
                ("edit.setGeometry", json!({"layer": "parcels", "row": 0, "geometry": square}), 2),
                ("edit.reshape", json!({"line": bump}), 2),
                ("edit.cutPolygon", json!({"line": across}), 1),
            ]
        };
        for z in [Json::Null, json!(5.0)] {
            for (cmd, p, n) in runs(z.clone()) {
                s.map_mut().layers[0].selection = vec![0];
                let mark = s.notice_mark();
                s.run(cmd, &p).unwrap_or_else(|e| panic!("{cmd}: {e}"));
                let said = dropped(&s, mark);
                if z.is_null() {
                    assert!(said.is_empty(), "{cmd}: {said:?}");
                } else {
                    assert_eq!(said.len(), 1, "{cmd}: {said:?}");
                    let what = if cmd.ends_with("Feature") || cmd.ends_with("Geometry") { "more numbers" } else { "heights or measures" };
                    assert!(said[0].starts_with(&format!("{n} vertex(es) ")) && said[0].contains(what), "{cmd}: {said:?}");
                }
            }
        }
        let raised = runs(json!(5.0))[1].1["geometry"].clone();
        // Refused, the edit drops nothing, so says nothing; nor does one a script's later failure
        // rolls back.
        let mark = s.notice_mark();
        s.run("edit.setGeometry", &json!({"layer": "parcels", "row": 99, "geometry": raised})).unwrap_err();
        assert!(dropped(&s, mark).is_empty());
        let rows = s.map().layers[0].dataset.features.len();
        let script = format!(
            "edit.addFeature {}\nedit.setGeometry {}",
            json!({"layer": "parcels", "geometry": raised}),
            json!({"layer": "parcels", "row": 99, "geometry": raised})
        );
        let mark = s.notice_mark();
        s.run("script.run", &json!({"script": script})).unwrap_err();
        assert_eq!(s.map().layers[0].dataset.features.len(), rows, "the script's edit is rolled back");
        assert!(dropped(&s, mark).is_empty(), "{:?}", dropped(&s, mark));
    }

    #[test]
    fn coordinate_point_parameter_errors_preserve_data_and_history() {
        use rustgis_data::error::ErrorCode::{InvalidParameter, MissingParameter};
        let mut s = Session::new(crate::Project::default());
        s.run("edit.enable", &json!({"on": true})).unwrap();
        s.run("edit.addPoint", &json!({"x": 14.3, "y": -41.2, "name": "Survey"})).unwrap();
        s.run("edit.addPoint", &json!({"x": 15, "y": -40})).unwrap();
        s.run("edit.undo", &json!({})).unwrap();
        let before = serde_json::to_value(&s.project).unwrap();
        let history = (s.undo_labels().collect::<Vec<_>>(), s.redo_labels().collect::<Vec<_>>());
        let mut observed = Vec::new();
        let mut expected = Vec::new();
        for (p, code, detail) in [
            (json!({"y": 0}), MissingParameter, "x is required"),
            (json!({"x": null, "y": 0}), InvalidParameter, "x is required"),
            (json!({"x": 0}), MissingParameter, "y is required"),
            (json!({"x": 0, "y": null}), InvalidParameter, "y is required"),
            (json!({"x": false, "y": 0}), InvalidParameter, "x must be a number of degrees, or text such as \"74°0′22″W\""),
            (json!({"x": 0, "y": []}), InvalidParameter, "y must be a number of degrees, or text such as \"74°0′22″W\""),
            (json!({"x": "bad", "y": 0, "crs": "EPSG:3857"}), InvalidParameter, "x must be a number in EPSG:3857"),
            (json!({"x": 0, "y": {}, "crs": "EPSG:3857"}), InvalidParameter, "y must be a number in EPSG:3857"),
            (json!({"x": 181, "y": 0}), InvalidParameter, "longitude must be within ±180 and latitude within ±90"),
            (json!({"x": 0, "y": 91}), InvalidParameter, "longitude must be within ±180 and latitude within ±90"),
            (json!({"x": 0, "y": 0, "name": false}), InvalidParameter, "name must be text"),
            (json!({"x": 0, "y": 0, "position": "0, 0"}), InvalidParameter, "use x and y for a coordinate point"),
            (json!({"x": 0, "y": 0, "lon": 0}), InvalidParameter, "use x and y for a coordinate point"),
            (json!({"x": 0, "y": 0, "lat": 0}), InvalidParameter, "use x and y for a coordinate point"),
        ] {
            observed.push(s.run("edit.addPoint", &p).unwrap_err());
            expected.push(code.message(detail));
            assert_eq!(serde_json::to_value(&s.project).unwrap(), before, "{p}");
            assert_eq!((s.undo_labels().collect::<Vec<_>>(), s.redo_labels().collect::<Vec<_>>()), history, "{p}");
        }

        for command in ["map.goToXY", "map.convertPosition"] {
            let error = s.run(command, &json!({"x": 181, "y": 0})).unwrap_err();
            observed.push(error);
            expected.push(InvalidParameter.message("longitude must be within ±180 and latitude within ±90"));
            assert_eq!(serde_json::to_value(&s.project).unwrap(), before);
            assert_eq!((s.undo_labels().collect::<Vec<_>>(), s.redo_labels().collect::<Vec<_>>()), history);
        }
        for crs in [Json::Null, json!("EPSG:3857")] {
            for (mut p, code) in [(json!({"y": 0}), MissingParameter), (json!({"x": null, "y": 0}), InvalidParameter)] {
                p["crs"] = crs.clone();
                let error = s.run("map.goToXY", &p).unwrap_err();
                observed.push(error);
                let key = if crs.is_null() { "lon" } else { "x" };
                expected.push(code.message(format!("{key} is required (or a position)")));
                assert_eq!(serde_json::to_value(&s.project).unwrap(), before);
                assert_eq!((s.undo_labels().collect::<Vec<_>>(), s.redo_labels().collect::<Vec<_>>()), history);
            }
        }
        assert_eq!(observed, expected);
        s.run("edit.redo", &json!({})).unwrap();
        assert_eq!(s.map().layers[0].dataset.features.len(), 2);
        assert_eq!(s.map().layers[0].dataset.value(0, 0), &Value::Text("Survey".into()));
    }

    #[test]
    fn attribute_parameter_errors_match_prepared_tables_without_changing_history() {
        use crate::cmd::reads::{read_ahead, read_land};
        use rustgis_data::error::ErrorCode::{InvalidParameter, MissingParameter};
        let standing = |s: &Session| {
            let history =
                |steps: &[crate::Step]| steps.iter().map(|step| json!([step.0, step.1, step.2, step.3, step.4])).collect::<Vec<_>>();
            json!({"project": s.project, "activeLayer": s.active_layer, "tableLayer": s.table_layer,
                "tableStandalone": s.table_standalone, "selectedLayers": s.selected_layers(),
                "state": s.state, "saved": s.saved_state(), "dirty": s.dirty(),
                "undo": history(&s.undo), "redo": history(&s.redo)})
        };
        let (mut observed_routes, mut expected_routes) = (Vec::new(), Vec::new());
        for route in ["layer", "table", "prepared table"] {
            let mut s = Session::new(crate::Project::default());
            let mut ds = Dataset::new(
                "inputs",
                GeometryType::None,
                vec![Field::new("n", FieldType::Double), Field::new("Name", FieldType::Text), Field::new("NAME", FieldType::Text)],
            );
            ds.push(None, vec![Value::Float(7.0), Value::Text("a".into()), Value::Text("b".into())]);
            let target =
                if route == "layer" { json!({"layer": s.map_mut().add_dataset(ds)}) } else { json!({"table": s.project.add_table(ds)}) };
            if route == "layer" {
                let id = target["layer"].as_u64().unwrap() as u32;
                s.active_layer = Some(id);
                s.table_layer = Some(id);
                s.map_mut().layer_mut(id).unwrap().selection = vec![0];
            } else {
                s.project.tables[0].selection = vec![0];
                s.table_standalone = Some(s.project.tables[0].id);
            }
            s.run("edit.enable", &json!({"on": true})).unwrap();
            let invoke = |s: &mut Session, command, mut p: Json| {
                p.as_object_mut().unwrap().extend(target.as_object().unwrap().clone());
                if route == "prepared table" {
                    let ahead = read_ahead(s, command, &p)?;
                    assert!(ahead.reads());
                    let read = ahead.run(&rustgis_analysis::control::Control::stoppable())?;
                    read_land(s, read)
                } else {
                    s.run(command, &p)
                }
            };
            invoke(&mut s, "edit.setValue", json!({"row": 0, "field": "n", "value": 3})).unwrap();
            s.run("edit.undo", &json!({})).unwrap();
            s.mark_saved();
            assert!(s.can_undo() && s.can_redo());
            let before = standing(&s);
            let history = (s.undo_labels().collect::<Vec<_>>(), s.redo_labels().collect::<Vec<_>>());
            let mut observed = Vec::new();
            let mut expected = Vec::new();
            for (command, p, code, detail) in [
                ("edit.setValue", json!({"field": "n"}), MissingParameter, "row is required (a non-negative whole number)"),
                ("edit.setValue", json!({"row": null, "field": "n"}), InvalidParameter, "row is required (a non-negative whole number)"),
                ("edit.setValue", json!({"row": -1, "field": "n"}), InvalidParameter, "row is required (a non-negative whole number)"),
                ("edit.setValue", json!({"row": 0.5, "field": "n"}), InvalidParameter, "row is required (a non-negative whole number)"),
                ("edit.setValue", json!({"row": "0", "field": "n"}), InvalidParameter, "row is required (a non-negative whole number)"),
                ("edit.setValue", json!({"row": 0}), MissingParameter, "field is required (text)"),
                ("edit.setValue", json!({"row": 0, "field": null}), InvalidParameter, "field is required (text)"),
                ("edit.setValue", json!({"row": 0, "field": 1}), InvalidParameter, "field is required (text)"),
                (
                    "edit.setValue",
                    json!({"row": 0, "field": "n", "classStyle": null}),
                    InvalidParameter,
                    "classStyle must be true or false",
                ),
                (
                    "edit.setValue",
                    json!({"row": 0, "field": "n", "classStyle": "true"}),
                    InvalidParameter,
                    "classStyle must be true or false",
                ),
                ("edit.calculateField", json!({"expression": "1"}), MissingParameter, "field is required (text)"),
                ("edit.calculateField", json!({"field": null, "expression": "1"}), InvalidParameter, "field is required (text)"),
                ("edit.calculateField", json!({"field": false, "expression": "1"}), InvalidParameter, "field is required (text)"),
                ("edit.calculateField", json!({"field": "n"}), MissingParameter, "expression is required (non-empty text)"),
                (
                    "edit.calculateField",
                    json!({"field": "n", "expression": null}),
                    InvalidParameter,
                    "expression is required (non-empty text)",
                ),
                (
                    "edit.calculateField",
                    json!({"field": "n", "expression": 1}),
                    InvalidParameter,
                    "expression is required (non-empty text)",
                ),
                (
                    "edit.calculateField",
                    json!({"field": "n", "expression": "  "}),
                    InvalidParameter,
                    "expression is required (non-empty text)",
                ),
            ] {
                observed.push(invoke(&mut s, command, p.clone()).unwrap_err());
                expected.push(code.message(detail));
                assert_eq!(standing(&s), before, "{route}: {command} {p}");
                assert_eq!((s.undo_labels().collect::<Vec<_>>(), s.redo_labels().collect::<Vec<_>>()), history, "{route}: {command} {p}");
            }
            for (p, code, detail) in [
                (json!({"row": 1, "field": "n", "value": 2}), Some("error.row-not-found"), "no such row"),
                (json!({"row": 1, "field": "gone", "value": 2}), Some("error.field-not-found"), "no field named 'gone'"),
                (json!({"row": 1, "value": 2}), Some("error.missing-parameter"), "field is required (text)"),
                (
                    json!({"row": 1, "field": "name", "value": 2}),
                    None,
                    "field name 'name' is ambiguous: case-insensitive collision between 'Name' and 'NAME'; use an exact field name",
                ),
                (json!({"row": 1, "field": "n", "value": "inf"}), None, "'inf' isn't a finite number, which a Double field holds"),
                (json!({"row": {}, "field": "n"}), Some("error.invalid-parameter"), "row is required (a non-negative whole number)"),
                (json!({"row": true, "field": "n"}), Some("error.invalid-parameter"), "row is required (a non-negative whole number)"),
            ] {
                let error = invoke(&mut s, "edit.setValue", p.clone()).unwrap_err();
                assert_eq!(rustgis_data::error::Fail::from_legacy(error.as_str()).body(), detail, "{route}: {p}");
                observed.push(error);
                expected.push(code.map_or_else(|| detail.to_string(), |code| format!("[{code}] {detail}")));
                assert_eq!(standing(&s), before, "{route}: {p}");
            }
            #[cfg(target_pointer_width = "32")]
            {
                let error = invoke(&mut s, "edit.setValue", json!({"row": u64::MAX, "field": "gone"})).unwrap_err();
                observed.push(error);
                expected.push("[error.row-not-found] no such row".to_string());
                assert_eq!(standing(&s), before);
            }
            // A valid row still writes after all refusals, and its history remains usable.
            invoke(&mut s, "edit.setValue", json!({"row": 0, "field": "n", "value": 9.25})).unwrap();
            let t = super::target(&s, &target).unwrap();
            assert_eq!(data(&s, t).unwrap().value(0, 0), &Value::Float(9.25));
            s.run("edit.undo", &json!({})).unwrap();
            assert_eq!(data(&s, t).unwrap().value(0, 0), &Value::Float(7.0));
            s.run("edit.redo", &json!({})).unwrap();
            assert_eq!(data(&s, t).unwrap().value(0, 0), &Value::Float(9.25));
            s.run("edit.undo", &json!({})).unwrap();
            invoke(&mut s, "edit.setValue", json!({"row": 0, "field": "n", "value": 3})).unwrap();
            s.run("edit.undo", &json!({})).unwrap();
            observed_routes.push((route, observed));
            expected_routes.push((route, expected));
            s.run("edit.redo", &json!({})).unwrap();
            let t = super::target(&s, &target).unwrap();
            assert_eq!(data(&s, t).unwrap().value(0, 0), &Value::Float(3.0));
            invoke(&mut s, "edit.calculateField", json!({"field": "n", "expression": "n + 1.5"})).unwrap();
            assert_eq!(data(&s, t).unwrap().value(0, 0), &Value::Float(4.5));
            s.run("edit.undo", &json!({})).unwrap();
            assert_eq!(data(&s, t).unwrap().value(0, 0), &Value::Float(3.0));
            s.run("edit.redo", &json!({})).unwrap();
            assert_eq!(data(&s, t).unwrap().value(0, 0), &Value::Float(4.5));
            invoke(&mut s, "edit.setValue", json!({"row": 0, "field": "n"})).unwrap();
            assert_eq!(data(&s, t).unwrap().value(0, 0), &Value::Null, "an omitted value stays null");
            s.run("edit.undo", &json!({})).unwrap();
            assert_eq!(data(&s, t).unwrap().value(0, 0), &Value::Float(4.5));
        }
        assert_eq!(observed_routes, expected_routes);
    }

    /// A standalone table calculation can name source rows in the same compact form as Delete.
    /// The live and prepared paths write exactly that subset; omitted or null rows write every
    /// row, and one invalid row refuses the whole edit (#5559).
    #[test]
    fn calculate_field_on_a_table_honours_rows() {
        use crate::cmd::reads::{read_ahead, read_land};

        let fresh = || {
            let mut s = Session::new(crate::Project::default());
            let mut ds = Dataset::new("numbers", GeometryType::None, vec![Field::new("n", FieldType::Integer)]);
            for n in 1..=4 {
                ds.push(None, vec![Value::Int(n)]);
            }
            let table = s.project.add_table(ds);
            s.map_mut().editing.settings.enabled = true;
            (s, table)
        };
        let values = |s: &Session, table| {
            let ds = &s.project.table(table).unwrap().dataset;
            (0..ds.features.len()).map(|row| ds.value(row, 0).to_value()).collect::<Vec<_>>()
        };
        let run = |s: &mut Session, p: &Json, prepared: bool| -> CmdResult {
            if prepared {
                let ahead = read_ahead(s, "edit.calculateField", p)?;
                assert!(ahead.reads());
                read_land(s, ahead.run(&rustgis_analysis::control::Control::stoppable())?)
            } else {
                s.run("edit.calculateField", p)
            }
        };

        for prepared in [false, true] {
            for (rows, expected, written) in [
                (Some(json!([1])), vec![1, 20, 3, 4], 1),
                (Some(json!([[2, 3]])), vec![1, 2, 30, 40], 2),
                (Some(json!([1, [1, 2], 2])), vec![1, 20, 30, 4], 2),
                (Some(json!([])), vec![1, 2, 3, 4], 0),
                (Some(Json::Null), vec![10, 20, 30, 40], 4),
                (None, vec![10, 20, 30, 40], 4),
            ] {
                let (mut s, table) = fresh();
                let mut p = json!({"table": table, "field": "n", "expression": "n * 10"});
                if let Some(rows) = rows {
                    p["rows"] = rows;
                }
                assert_eq!(run(&mut s, &p, prepared).unwrap()["rows"], written);
                assert_eq!(values(&s, table), expected.into_iter().map(Value::Int).collect::<Vec<_>>(), "prepared {prepared}: {p}");
            }

            for rows in [json!([4]), json!([[3, 2]]), json!([true]), json!(true), json!([[0, u64::MAX]])] {
                let (mut s, table) = fresh();
                let p = json!({"table": table, "rows": rows, "field": "n", "expression": "n * 10"});
                let before = serde_json::to_value(&s.project).unwrap();
                assert!(run(&mut s, &p, prepared).is_err(), "prepared {prepared}: {p}");
                assert_eq!(serde_json::to_value(&s.project).unwrap(), before, "prepared {prepared}: {p}");
                assert_eq!(values(&s, table), [1, 2, 3, 4].map(Value::Int));
            }
        }

        let (mut s, table) = fresh();
        s.run("select.byAttributes", &json!({"table": table, "where": "n = 2 OR n = 4"})).unwrap();
        assert_eq!(s.project.table(table).unwrap().selection, [1, 3]);
        let p = json!({"table": table, "field": "n", "expression": "n * 10"});
        assert_eq!(s.run("edit.calculateField", &p).unwrap()["rows"], 4);
        assert_eq!(values(&s, table), [10, 20, 30, 40].map(Value::Int));

        let (mut s, _) = fresh();
        let layer = s.map_mut().add_dataset({
            let mut ds = Dataset::new("layer", GeometryType::None, vec![Field::new("n", FieldType::Integer)]);
            ds.push(None, vec![Value::Int(1)]);
            ds
        });
        let before = serde_json::to_value(&s.project).unwrap();
        let error = s.run("edit.calculateField", &json!({"layer": layer, "rows": [0], "field": "n", "expression": "n * 10"})).unwrap_err();
        assert!(error.contains("standalone table"), "{error}");
        assert_eq!(serde_json::to_value(&s.project).unwrap(), before);

        let (mut s, table) = fresh();
        s.map_mut().editing.settings.enabled = false;
        let before = serde_json::to_value(&s.project).unwrap();
        let error = s.run("edit.calculateField", &json!({"table": table, "rows": [1], "field": "n", "expression": "n * 10"})).unwrap_err();
        assert_eq!(ErrorCode::from_message(&error), Some(ErrorCode::EditingDisabled));
        assert_eq!(serde_json::to_value(&s.project).unwrap(), before);
    }

    /// A queued calculation naming rows keeps their identity from admission until its worker
    /// starts. An all-row calculation instead refreshes to the table left by the earlier edit.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn calculate_field_rows_changed_while_waiting_are_refused() {
        use crate::cmd::reads::{read_ahead, read_land};
        use rustgis_analysis::control::Control;

        let fresh = || {
            let mut s = Session::new(crate::Project::default());
            s.run("layer.addDataText", &json!({"fileName": "numbers.csv", "text": "n\n1\n2\n3\n4\n"})).unwrap();
            s.run("edit.enable", &json!({"on": true})).unwrap();
            s
        };
        let values = |s: &Session| {
            let table = &s.project.tables[0];
            (0..table.dataset.features.len()).map(|row| table.dataset.value(row, 0).to_value()).collect::<Vec<_>>()
        };

        let mut s = fresh();
        let explicit = json!({"table": "numbers", "rows": [1], "field": "n", "expression": "n * 10"});
        let waiting = read_ahead(&mut s, "edit.calculateField", &explicit).unwrap();
        s.run("edit.delete", &json!({"table": "numbers", "rows": [0]})).unwrap();
        let before = serde_json::to_value(&s.project.tables).unwrap();
        let err = waiting.refresh_table_input(&mut s).err().unwrap();
        assert!(err.contains("the table changed while the edit was waiting"), "{err}");
        assert_eq!(serde_json::to_value(&s.project.tables).unwrap(), before);
        assert_eq!(values(&s), [2, 3, 4].map(Value::Int));

        let mut s = fresh();
        let all = json!({"table": "numbers", "field": "n", "expression": "n * 10"});
        let waiting = read_ahead(&mut s, "edit.calculateField", &all).unwrap();
        s.run("edit.delete", &json!({"table": "numbers", "rows": [0]})).unwrap();
        let waiting = waiting.refresh_table_input(&mut s).unwrap();
        let read = waiting.run(&Control::new()).unwrap();
        assert_eq!(read_land(&mut s, read).unwrap()["rows"], 3);
        assert_eq!(values(&s), [20, 30, 40].map(Value::Int));
    }

    /// Loss notices from a subset count only the rows Calculate Field actually evaluates.
    #[test]
    fn table_calculation_notices_count_only_named_rows() {
        let mut s = Session::new(crate::Project::default());
        let mut ds = Dataset::new("numbers", GeometryType::None, vec![Field::new("source", FieldType::Double)]);
        for n in [2.5, 3.5, 4.0, 5.5] {
            ds.push(None, vec![Value::Float(n)]);
        }
        // The schema names a target column whose old rows have no cells. Only the selected rows
        // are unwritten calculation results.
        ds.fields.push(Field::new("whole", FieldType::Integer));
        let table = s.project.add_table(ds);
        s.map_mut().editing.settings.enabled = true;
        s.run("edit.calculateField", &json!({"table": table, "rows": [[1, 2]], "field": "whole", "expression": "source"})).unwrap();
        let ds = &s.project.table(table).unwrap().dataset;
        assert_eq!(
            (0..4).map(|row| ds.value(row, 1).to_value()).collect::<Vec<_>>(),
            vec![Value::Null, Value::Null, Value::Null, Value::Null]
        );
        let truncated: Vec<_> = s.notices.iter().filter(|notice| notice.loss() == Some(LossCode::ChangedTruncated)).collect();
        assert_eq!(truncated.len(), 1, "{truncated:?}");
        assert!(truncated[0].text.contains("1 result lost its fraction"), "{}", truncated[0].text);
        let unwritten: Vec<_> = s.notices.iter().filter(|notice| notice.loss() == Some(LossCode::DroppedCalculationResult)).collect();
        assert_eq!(unwritten.len(), 1, "{unwritten:?}");
        assert!(unwritten[0].text.contains("2 rows") && unwritten[0].text.contains("rows 2, 3"), "{}", unwritten[0].text);
    }

    #[test]
    fn set_value_row_absence_keeps_script_and_task_context() {
        use rustgis_data::error::ErrorCode;
        let mut observed = Vec::new();
        for table in [false, true] {
            for task in [false, true] {
                let mut s = Session::new(crate::Project::default());
                let mut ds = Dataset::new("inputs", GeometryType::None, vec![Field::new("n", FieldType::Double)]);
                ds.push(None, vec![Value::Float(7.0)]);
                let target = if table { json!({"table": s.project.add_table(ds)}) } else { json!({"layer": s.map_mut().add_dataset(ds)}) };
                s.run("edit.enable", &json!({"on": true})).unwrap();
                let mut p = target.clone();
                p.as_object_mut().unwrap().extend(json!({"row": 1, "field": "n", "value": 2}).as_object().unwrap().clone());
                if task {
                    s.run(
                        "task.new",
                        &json!({"name": "Row edit", "steps": [{"title": "Edit row", "command": "edit.setValue", "params": p}]}),
                    )
                    .unwrap();
                }
                let before = serde_json::to_value(&s.project).unwrap();
                let history = (s.undo_labels().collect::<Vec<_>>(), s.redo_labels().collect::<Vec<_>>());
                let error = if task {
                    s.run("task.run", &json!({"task": "Row edit"})).unwrap_err()
                } else {
                    s.run("script.run", &json!({"script": format!("edit.setValue {p}")})).unwrap_err()
                };
                if table && task {
                    assert!(error.contains("tasks cannot write standalone tables"), "{error}");
                    assert_eq!(ErrorCode::from_message(&error), None);
                } else {
                    assert!(error.contains("no such row"), "{error}");
                    assert!(error.contains(if task { "Edit row" } else { "line 1" }), "{error}");
                    observed.push(ErrorCode::from_message(&error).map(|code| code.spec().id));
                }
                assert_eq!(serde_json::to_value(&s.project).unwrap(), before);
                assert_eq!((s.undo_labels().collect::<Vec<_>>(), s.redo_labels().collect::<Vec<_>>()), history);
            }
        }
        assert_eq!(observed, [Some("error.row-not-found"); 3]);
    }

    #[test]
    fn named_field_and_table_lookup_errors_keep_their_codes() {
        use rustgis_data::error::ErrorCode;
        let mut s = Session::new(crate::Project::default());
        let ds = Dataset::new("lookup", GeometryType::None, vec![Field::new("n", FieldType::Double)]);
        let table = s.project.add_table(ds.clone());
        let layer = s.map_mut().add_dataset(ds);
        for target in [json!({"layer": layer}), json!({"table": table}), json!({"table": "lookup"})] {
            let mut p = target.clone();
            p["field"] = json!("gone");
            let error = s.run("edit.fieldAlias", &p).unwrap_err();
            assert_eq!(error, "[error.field-not-found] no field named 'gone'");
            assert_eq!(ErrorCode::from_message(&error), Some(ErrorCode::FieldNotFound));
            p["field"] = json!("n");
            p["alias"] = json!("Number");
            let result = s.run("edit.fieldAlias", &p).unwrap();
            assert_eq!(result["alias"], "Number");
            // An absent or malformed field parameter isn't a failed field lookup.
            for field in [Json::Null, json!(true)] {
                p["field"] = field;
                let error = s.run("edit.fieldAlias", &p).unwrap_err();
                assert_ne!(ErrorCode::from_message(&error), Some(ErrorCode::FieldNotFound));
            }
        }
        for (table, detail) in
            [(json!("gone"), "no standalone table named 'gone'"), (json!(4294967295u64), "no standalone table with id 4294967295")]
        {
            let error = s.run("edit.fieldAlias", &json!({"table": table, "field": "n"})).unwrap_err();
            assert_eq!(error, format!("[error.table-not-found] {detail}"));
            assert_eq!(ErrorCode::from_message(&error), Some(ErrorCode::TableNotFound));
        }
        for table in [json!(true), json!(-1), json!(1.5), json!({})] {
            let error = s.run("edit.fieldAlias", &json!({"table": table, "field": "n"})).unwrap_err();
            assert_ne!(ErrorCode::from_message(&error), Some(ErrorCode::TableNotFound));
        }
        // Ambiguous field names remain a distinct refusal, not a missing field.
        s.map_mut()
            .layer_mut(layer)
            .unwrap()
            .dataset
            .fields
            .extend([Field::new("Name", FieldType::Text), Field::new("NAME", FieldType::Text)]);
        let error = s.run("edit.fieldAlias", &json!({"layer": layer, "field": "name"})).unwrap_err();
        assert_ne!(ErrorCode::from_message(&error), Some(ErrorCode::FieldNotFound));
    }

    /// What a tally of one write says in a preview (`WriteLosses::previewed`) is what the preview
    /// says of the same result when it holds it (`held`, then `Loss::previewed`): the two readings
    /// of a loss don't drift apart.
    #[test]
    fn a_losses_tally_previews_as_the_result_it_counts() {
        use rustgis_data::query::Fault;
        let at = Value::parse("2026-11-23T10:30:00", FieldType::DateTime);
        let cases: Vec<(Value, Option<Fault>, FieldType, Option<PreviewLoss>)> = vec![
            (Value::Float(1e300), None, FieldType::Integer, Some(PreviewLoss::Range)),
            (Value::Float(2.5), None, FieldType::Integer, Some(PreviewLoss::Fraction)),
            (Value::Float(f64::NAN), None, FieldType::Double, Some(PreviewLoss::NotANumber)),
            (Value::Float(f64::INFINITY), None, FieldType::Double, Some(PreviewLoss::NotFinite)),
            (Value::Text("n/a".into()), None, FieldType::Integer, Some(PreviewLoss::Unheld)),
            (at, None, FieldType::Date, Some(PreviewLoss::Time)),
            (Value::Null, Some(Fault::DivisionByZero), FieldType::Double, Some(PreviewLoss::Error(Fault::DivisionByZero))),
            (Value::Float(2.0), None, FieldType::Integer, None),
            (Value::Null, None, FieldType::Double, None),
        ];
        for (value, fault, ty, expected) in cases {
            let result = (value.clone(), fault);
            let held = held(result.clone(), ty);
            let by_held = held.other.or(held.cut).and_then(Loss::previewed);
            let by_tally = {
                let mut losses = WriteLosses::default();
                losses.write(0, result, ty);
                losses.previewed()
            };
            assert_eq!(by_held, expected, "{value:?} into {ty:?}");
            assert_eq!(by_tally, by_held, "{value:?} into {ty:?}");
        }
    }

    /// A null an expression's error wrote says so, by kind with its count and first rows, on a
    /// layer and a table, from the language and from the earlier calculator; a clean run, and
    /// nulls read from the data, say nothing.
    #[test]
    fn calculation_errors_are_said() {
        for table in [false, true] {
            let mut s = Session::new(crate::Project::default());
            let fields = ["n", "Pop Est", "r"].map(|f| Field::new(f, FieldType::Double)).to_vec();
            let mut ds = Dataset::new("calc", GeometryType::None, fields);
            for n in [Value::Float(2.0), Value::Float(0.0), Value::Null, Value::Float(0.0), Value::Float(0.0), Value::Float(0.0)] {
                ds.push(None, vec![n, Value::Float(5.0), Value::Null]);
            }
            let target = if table {
                json!({"table": s.project.add_table(ds)})
            } else {
                let id = s.map_mut().add_dataset(ds);
                json!({"layer": id})
            };
            for (expression, said) in [
                ("1 / n", vec!["Calculate Field: 'r' is null in 4 rows because of a division by zero (rows 2, 4, 5…)"]),
                ("Pop Est / n", vec!["Calculate Field: 'r' is null in 4 rows because of a division by zero (rows 2, 4, 5…)"]),
                (
                    "if(n = 2, sqrt(0 - n), n * 2)",
                    vec!["Calculate Field: 'r' is null in 1 row because of the square root of a negative number (row 1)"],
                ),
                ("n * 2", vec![]),
            ] {
                let mut p = target.clone();
                p["field"] = json!("r");
                p["expression"] = json!(expression);
                let mark = s.notice_mark();
                s.run("edit.calculateField", &p).unwrap();
                let notices = s.notices_since(mark);
                assert_eq!(notices.iter().map(|n| n.text.as_str()).collect::<Vec<_>>(), said, "{expression}, table {table}");
                assert!(notices.iter().all(|n| n.loss() == Some(LossCode::DroppedCalculationResult)
                    && n.severity == rustgis_data::diagnostics::Severity::Warning
                    && !n.error));
            }
        }
        // The earlier calculator doesn't join a stored infinity as text either.
        let mut ds = Dataset::new("odd", GeometryType::None, vec![Field::new("Pop Est", FieldType::Double)]);
        ds.push(None, vec![Value::Float(f64::INFINITY)]);
        let calc = Calc::parse("Pop Est + 1", &ds).unwrap();
        assert_eq!(calc.eval_or_fault(&ds, 0), (Value::Null, Some(rustgis_data::query::Fault::NotANumber)));
        // Nor stores one it overflows to: it is null, too large.
        ds.push(None, vec![Value::Float(1e308)]);
        // A row an edit writes twice is counted once.
        // A later write's different loss is still counted.
        let mut losses = WriteLosses::once_per_row();
        losses.write(4, (Value::Float(1.0), None), FieldType::Double);
        for row in [4, 4] {
            losses.write(row, (Value::Null, Some(rustgis_data::query::Fault::DivisionByZero)), FieldType::Double);
        }
        let said: Vec<String> =
            losses.notices(NoticeText::term("Rule"), "n", FieldType::Double).iter().map(|(_, text)| text.english()).collect();
        assert_eq!(said, ["Rule: 'n' is null in 1 row because of a division by zero (row 5)"]);
        let calc = Calc::parse("'pop ' + Pop Est", &ds).unwrap();
        assert_eq!(calc.eval_or_fault(&ds, 0), (Value::Null, Some(rustgis_data::query::Fault::NotANumber)));
        let calc = Calc::parse("Pop Est * 10", &ds).unwrap();
        assert_eq!(calc.eval_or_fault(&ds, 1), (Value::Null, Some(rustgis_data::query::Fault::Overflow)));
    }

    /// Calculate Field never adds fields: layer and table callers get the same next step.
    #[test]
    fn missing_calculation_field_points_to_add_field() {
        use crate::cmd::reads::{read_ahead, read_land};
        let mut errors = Vec::new();
        for route in ["layer", "table", "prepared table"] {
            let mut s = Session::new(crate::Project::default());
            let mut ds = Dataset::new("calc", GeometryType::None, vec![Field::new("n", FieldType::Double)]);
            ds.push(None, vec![Value::Float(7.0)]);
            let target = if route != "layer" {
                json!({"table": s.project.add_table(ds)})
            } else {
                let id = s.map_mut().add_dataset(ds);
                s.active_layer = Some(id);
                json!({"layer": id})
            };
            let mut p = target.clone();
            p["field"] = json!("T2");
            p["expression"] = json!("n * 2");
            let invoke = |s: &mut Session, p: &Json| -> CmdResult {
                if route == "prepared table" {
                    let ahead = read_ahead(s, "edit.calculateField", p)?;
                    assert!(ahead.reads());
                    read_land(s, ahead.run(&rustgis_analysis::control::Control::stoppable())?)
                } else {
                    s.run("edit.calculateField", p)
                }
            };
            let before = serde_json::to_value(&s.project).unwrap();
            let history = (s.undo_labels().collect::<Vec<_>>(), s.redo_labels().collect::<Vec<_>>());
            let error = invoke(&mut s, &p).unwrap_err();
            errors.push(error);
            assert_eq!(serde_json::to_value(&s.project).unwrap(), before, "{route}");
            assert_eq!((s.undo_labels().collect::<Vec<_>>(), s.redo_labels().collect::<Vec<_>>()), history, "{route}");
            let t = super::target(&s, &target).unwrap();
            assert!(data(&s, t).unwrap().field_index("T2").is_none());
            assert_eq!(data(&s, t).unwrap().value(0, 0), &Value::Float(7.0));
            let mut add = target;
            add["name"] = json!("T2");
            add["type"] = json!("double");
            s.run("edit.addField", &add).unwrap();
            invoke(&mut s, &p).unwrap();
            let ds = data(&s, t).unwrap();
            assert_eq!(ds.value(0, ds.field_index("T2").unwrap()), &Value::Float(14.0));
        }
        assert_eq!(errors, vec!["[error.field-not-found] no field named 'T2'; use Add Field (edit.addField) first".to_string(); 3]);
    }

    /// An edit by field name picks the field named exactly so, else the only one named so but
    /// for case; a name matching case twins but neither exactly is refused, changing nothing
    /// (#1955). On a layer and a standalone table, as the GeoJSON and CSV readers make twins.
    #[test]
    fn edits_by_field_name_pick_the_exact_field() {
        let names = |s: &Session, t: Target| -> Vec<String> { data(s, t).unwrap().fields.iter().map(|f| f.name.clone()).collect() };
        let row = |s: &Session, t: Target| -> Vec<Value> { data(s, t).unwrap().features[0].attrs.clone() };
        for table in [false, true] {
            let fresh = |fields: &[&str]| {
                let mut s = Session::new(crate::Project::default());
                let fields = fields.iter().map(|f| Field::new(*f, FieldType::Text)).collect();
                let mut ds = Dataset::new("twins", GeometryType::None, fields);
                let n = ds.fields.len();
                ds.push(None, (0..n).map(|i| Value::Text(format!("2020-01-0{}", i + 1))).collect());
                let target = if table {
                    json!({"table": s.project.add_table(ds)})
                } else {
                    let id = s.map_mut().add_dataset(ds);
                    json!({"layer": id})
                };
                let t = super::target(&s, &target).unwrap();
                (s, target, t)
            };
            let with = |target: &Json, extra: Json| {
                let mut p = target.clone();
                for (k, v) in extra.as_object().unwrap() {
                    p[k] = v.clone();
                }
                p
            };
            let date = |d: &str| Value::Text(d.into());

            // The exact twin is the one changed.
            let (mut s, target, t) = fresh(&["Name", "name"]);
            s.run("edit.setValue", &with(&target, json!({"row": 0, "field": "name", "value": "CHANGED"}))).unwrap();
            assert_eq!(row(&s, t), [date("2020-01-01"), date("CHANGED")], "setValue, table {table}");
            s.run("edit.calculateField", &with(&target, json!({"field": "name", "expression": "'calc'"}))).unwrap();
            assert_eq!(row(&s, t), [date("2020-01-01"), date("calc")], "calculateField, table {table}");
            let (mut s, target, t) = fresh(&["Name", "name"]);
            s.run("edit.convertField", &with(&target, json!({"field": "name", "type": "date"}))).unwrap();
            let types: Vec<FieldType> = data(&s, t).unwrap().fields.iter().map(|f| f.ty).collect();
            assert_eq!(types, [FieldType::Text, FieldType::Date], "convertField, table {table}");
            let (mut s, target, t) = fresh(&["Name", "name"]);
            s.run("edit.deleteField", &with(&target, json!({"field": "name"}))).unwrap();
            assert_eq!(names(&s, t), ["Name"], "deleteField, table {table}");

            // A unique name but for case still finds its field.
            let (mut s, target, t) = fresh(&["Name", "other"]);
            s.run("edit.setValue", &with(&target, json!({"row": 0, "field": "NAME", "value": "CHANGED"}))).unwrap();
            assert_eq!(row(&s, t), [date("CHANGED"), date("2020-01-02")], "unique setValue, table {table}");
            s.run("edit.calculateField", &with(&target, json!({"field": "NAME", "expression": "'calc'"}))).unwrap();
            assert_eq!(row(&s, t), [date("calc"), date("2020-01-02")], "unique calculateField, table {table}");
            s.run("edit.deleteField", &with(&target, json!({"field": "NAME"}))).unwrap();
            assert_eq!(names(&s, t), ["other"], "unique deleteField, table {table}");

            // A name matching both twins but neither exactly is refused, and nothing changes.
            let (mut s, target, t) = fresh(&["Name", "name"]);
            for (command, extra) in [
                ("edit.setValue", json!({"row": 0, "field": "NAME", "value": "CHANGED"})),
                ("edit.calculateField", json!({"field": "NAME", "expression": "'calc'"})),
                ("edit.convertField", json!({"field": "NAME", "type": "date"})),
                ("edit.deleteField", json!({"field": "NAME"})),
            ] {
                let error = s.run(command, &with(&target, extra)).unwrap_err();
                assert_eq!(
                    error, "field name 'NAME' is ambiguous: case-insensitive collision between 'Name' and 'name'; use an exact field name",
                    "{command}, table {table}"
                );
                assert_eq!(names(&s, t), ["Name", "name"], "{command}, table {table}");
                assert_eq!(row(&s, t), [date("2020-01-01"), date("2020-01-02")], "{command}, table {table}");
                let types: Vec<FieldType> = data(&s, t).unwrap().fields.iter().map(|f| f.ty).collect();
                assert_eq!(types, [FieldType::Text, FieldType::Text], "{command}, table {table}");
            }
        }
    }

    /// What a layer keeps by a field's name is read from the first field so named ignoring case,
    /// whichever twin's name it stores. Deleting that field takes and says what read it; deleting
    /// its twin, which nothing read, leaves all of it and says nothing (#1955).
    #[test]
    fn deleting_a_case_twin_takes_what_read_it() {
        for stored in ["Name", "name"] {
            for (deleted, read) in [("name", false), ("Name", true)] {
                let mut s = Session::new(crate::Project::default());
                let fields = ["Name", "name", "n"].map(|f| Field::new(f, FieldType::Double)).to_vec();
                let mut ds = Dataset::new("twins", GeometryType::Point, fields);
                let at = Geometry::Point(rustgis_data::Coord::new(3.0, 4.0));
                ds.push(Some(at), vec![Value::Float(1.0), Value::Float(2.0), Value::Float(3.0)]);
                let id = s.map_mut().add_dataset(ds);
                s.run("layer.symbology", &json!({"layer": id, "type": "unique", "field": "n"})).unwrap();
                // (layer.diagram refuses a twin's name now: the slice is put there as a project
                // from before would have it.)
                s.run("layer.diagram", &json!({"layer": id, "kind": "pie", "fields": ["n"]})).unwrap();
                let l = s.map_mut().layer_mut(id).unwrap();
                if let Some(dg) = &mut l.diagram
                    && let Some(mut slice) = dg.categories.first().cloned()
                {
                    slice.field = stored.into();
                    dg.categories.insert(0, slice);
                }
                if let rustgis_map::Renderer::Unique { field, .. } = &mut l.renderer {
                    *field = stored.into();
                }
                l.labels.default.field = stored.into();
                l.labels.enabled = true;
                let mut other = l.labels.default.clone();
                other.name = "Other".into();
                // One whose text is an expression that still reads goes the same way.
                let mut by_text = other.clone();
                by_text.name = "Expr".into();
                by_text.by.text = Some("n * 2".into());
                l.labels.classes.extend([other, by_text]);
                let kind = rustgis_map::design::DomainKind::Range { min: 0.0, max: 10.0 };
                l.design.domains.push(rustgis_map::design::Domain { field: stored.into(), kind });
                let mark = s.notice_mark();
                s.run("edit.deleteField", &json!({"layer": id, "field": deleted})).unwrap();
                let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
                let l = s.map().layer(id).unwrap();
                let slices: Vec<&str> = l.diagram.as_ref().unwrap().categories.iter().map(|c| c.field.as_str()).collect();
                let case = format!("'{stored}' stored, '{deleted}' deleted: {said:?}");
                if read {
                    assert_eq!(l.renderer.field(), None, "{case}");
                    assert!(l.design.domains.is_empty(), "{case}");
                    assert_eq!(slices, ["n"], "{case}");
                    for part in [
                        "its classes read the deleted field Name",
                        "the deleted field Name, so it starts again",
                        // Expr's text comes from its expression, which still reads: not said.
                        "its label class Other used the deleted field Name, so it labels field name",
                        "its diagram drew the deleted field Name",
                        "its data design used the deleted field Name, so it loses its domain",
                    ] {
                        assert!(said.iter().any(|n| n.contains(part)), "{part}: {case}");
                    }
                    assert_eq!(l.labels.classes.iter().map(|c| c.field.as_str()).collect::<Vec<_>>(), ["name", "name"], "{case}");
                } else {
                    assert_eq!(l.renderer.field(), Some(stored), "{case}");
                    assert!(l.labels.enabled && l.labels.default.field == stored, "{case}");
                    assert_eq!(l.labels.classes.iter().map(|c| c.field.as_str()).collect::<Vec<_>>(), [stored, stored], "{case}");
                    assert_eq!(l.design.domains.iter().map(|d| d.field.as_str()).collect::<Vec<_>>(), [stored], "{case}");
                    assert_eq!(slices, [stored, "n"], "{case}");
                    assert!(said.iter().all(|n| !n.contains("deleted field")), "{case}");
                }
            }
        }
    }

    /// A column renamed by `edit.fieldAlias` shows its alias while the field keeps its name, on a
    /// layer and a standalone table; an empty alias, null or the field's own name shows the name
    /// again; Undo and Redo take it back and forth; it is saved with the project; and a bad call
    /// changes nothing.
    #[test]
    fn a_renamed_column_keeps_its_field_name() {
        for table in [false, true] {
            let mut s = Session::new(crate::Project::default());
            let fields =
                vec![Field::new("pop", FieldType::Integer), Field::new("Name", FieldType::Text), Field::new("name", FieldType::Text)];
            let mut ds = Dataset::new("towns", GeometryType::None, fields);
            ds.push(None, vec![Value::Int(5), Value::Text("a".into()), Value::Text("b".into())]);
            let target = if table { json!({"table": s.project.add_table(ds)}) } else { json!({"layer": s.map_mut().add_dataset(ds)}) };
            let t = super::target(&s, &target).unwrap();
            let with = |extra: Json| {
                let mut p = target.clone();
                for (k, v) in extra.as_object().unwrap() {
                    p[k] = v.clone();
                }
                p
            };
            let shown = |s: &Session| -> Vec<String> { data(s, t).unwrap().fields.iter().map(|f| f.display().to_string()).collect() };
            let names = |s: &Session| -> Vec<String> { data(s, t).unwrap().fields.iter().map(|f| f.name.clone()).collect() };

            let answer = s.run("edit.fieldAlias", &with(json!({"field": "pop", "alias": "  Population  "}))).unwrap();
            assert_eq!(answer, json!({"field": "pop", "alias": "Population"}), "table {table}");
            assert_eq!(shown(&s), ["Population", "Name", "name"], "table {table}");
            assert_eq!(names(&s), ["pop", "Name", "name"], "table {table}");

            // Saved with the project, and read back.
            let saved = crate::Project::from_json(&serde_json::to_string(&s.project).unwrap()).unwrap();
            let reopened = match t {
                Target::Layer(id) => saved.maps[0].layer(id).map(|l| l.dataset.fields[0].display().to_string()),
                Target::Table(i) => saved.tables.get(i).map(|t| t.dataset.fields[0].display().to_string()),
            };
            assert_eq!(reopened.as_deref(), Some("Population"), "table {table}");

            // Undo shows the name again; Redo the alias.
            s.run("edit.undo", &json!({})).unwrap();
            assert_eq!(shown(&s), ["pop", "Name", "name"], "undo, table {table}");
            s.run("edit.redo", &json!({})).unwrap();
            assert_eq!(shown(&s), ["Population", "Name", "name"], "redo, table {table}");

            // An empty alias, null, a missing alias or the field's own name clears it.
            for clear in [json!({"alias": "   "}), json!({"alias": null}), json!({}), json!({"alias": "pop"})] {
                s.run("edit.fieldAlias", &with(json!({"field": "pop", "alias": "Population"}))).unwrap();
                let mut p = with(clear.clone());
                p["field"] = json!("pop");
                s.run("edit.fieldAlias", &p).unwrap();
                assert_eq!(data(&s, t).unwrap().fields[0].alias, None, "{clear}, table {table}");
            }

            // The exact case twin is renamed; one matching neither exactly, an unknown field, an
            // alias that isn't text or one too long are refused, changing nothing.
            s.run("edit.fieldAlias", &with(json!({"field": "name", "alias": "Second"}))).unwrap();
            assert_eq!(shown(&s), ["pop", "Name", "Second"], "twin, table {table}");
            for bad in [
                json!({"field": "NAME", "alias": "X"}),
                json!({"field": "nothing", "alias": "X"}),
                json!({"field": "pop", "alias": 5}),
                json!({"field": "pop", "alias": "x".repeat(ALIAS_MAX + 1)}),
                json!({"alias": "X"}),
            ] {
                assert!(s.run("edit.fieldAlias", &with(bad.clone())).is_err(), "{bad}, table {table}");
                assert_eq!(shown(&s), ["pop", "Name", "Second"], "{bad}, table {table}");
            }
            s.run("edit.fieldAlias", &with(json!({"field": "pop", "alias": "é".repeat(ALIAS_MAX)}))).unwrap();
        }
    }

    /// Converting and calculating geometry into a field named the same as another but for case
    /// work on the field named; the design guard follows the field design applies to; and design
    /// is refused on twins, which it couldn't tell apart (#1955).
    #[test]
    fn field_commands_and_case_twins() {
        let mut s = Session::new(crate::Project::default());
        let fields = vec![
            Field::new("Name", FieldType::Text),
            Field::new("name", FieldType::Text),
            Field::new("X", FieldType::Double),
            Field::new("x", FieldType::Double),
        ];
        let mut ds = Dataset::new("twins", GeometryType::Point, fields);
        let text = |t: &str| Value::Text(t.into());
        ds.push(
            Some(Geometry::Point(rustgis_data::Coord::new(3.0, 4.0))),
            vec![text("a"), text("2020-01-02"), Value::Float(0.0), Value::Float(0.0)],
        );
        let id = s.map_mut().add_dataset(ds);
        let domains = |s: &Session| -> Vec<String> { s.map().layer(id).unwrap().design.domains.iter().map(|d| d.field.clone()).collect() };
        // A domain stored as "name" applies to `Name`, the first so named: `name` may become
        // dates, `Name` may not.
        let kind = rustgis_map::design::DomainKind::Coded(vec![(text("a"), "A".into())]);
        s.map_mut().layer_mut(id).unwrap().design.domains.push(rustgis_map::design::Domain { field: "name".into(), kind });
        s.run("edit.convertField", &json!({"layer": id, "field": "name", "type": "date"})).unwrap();
        let error = s.run("edit.convertField", &json!({"layer": id, "field": "Name", "type": "date"})).unwrap_err();
        assert!(error.contains("has a domain"), "{error}");
        let types: Vec<FieldType> = s.map().layer(id).unwrap().dataset.fields.iter().map(|f| f.ty).collect();
        assert_eq!(types, [FieldType::Text, FieldType::Date, FieldType::Double, FieldType::Double]);
        // Calculate Geometry fills `x`, not `X`.
        let p = json!({"layer": id, "field": "x", "property": "x", "unit": "deg", "scope": "all", "overwrite": true});
        s.run("edit.calculateGeometry", &p).unwrap();
        let ds = &s.map().layer(id).unwrap().dataset;
        assert_eq!((ds.value(0, 2), ds.value(0, 3)), (rustgis_data::ValueRef::Float(0.0), rustgis_data::ValueRef::Float(3.0)));
        // A domain on either twin, by any case, is refused, and nothing changes.
        for field in ["X", "x", "NAME"] {
            let error = s.run("data.domain", &json!({"layer": id, "field": field, "min": 0, "max": 5})).unwrap_err();
            assert!(
                error.contains("ignoring case, and a domain reads its field by name ignoring case, so it would use the first"),
                "{field}: {error}"
            );
            assert_eq!(domains(&s), ["name"]);
        }
    }

    /// Design that names a field with a case twin (a calculation rule, contingent values, a subtype
    /// default) is refused, as domains are; a label class on a deleted field without a twin moves
    /// as before, without a word; Calculate Geometry replies with the field as it is named (#1955).
    #[test]
    fn case_twins_in_design_labels_and_replies() {
        let mut s = Session::new(crate::Project::default());
        let fields = vec![
            Field::new("X", FieldType::Double),
            Field::new("x", FieldType::Double),
            Field::new("code", FieldType::Integer),
            Field::new("Lon", FieldType::Double),
        ];
        let mut ds = Dataset::new("twins", GeometryType::Point, fields);
        let at = Geometry::Point(rustgis_data::Coord::new(3.0, 4.0));
        ds.push(Some(at), vec![Value::Float(0.0), Value::Float(0.0), Value::Int(1), Value::Float(0.0)]);
        let id = s.map_mut().add_dataset(ds);
        for (command, p) in [
            ("data.attributeRule", json!({"layer": id, "name": "r", "kind": "calculation", "field": "x", "expression": "1"})),
            ("data.contingentValues", json!({"layer": id, "name": "c", "fields": ["code", "X"], "combos": [[1, 0]]})),
            ("data.subtypes", json!({"layer": id, "field": "code", "subtypes": [{"code": 1, "name": "one", "defaults": {"x": 2}}]})),
        ] {
            let error = s.run(command, &p).unwrap_err();
            assert!(error.contains("so it would use the first: copy the first into a field of another name (Add Field, then Calculate Field) and delete it, or rename one in the source data"), "{command}: {error}");
        }
        let d = &s.map().layer(id).unwrap().design;
        assert!(d.rules.is_empty() && d.contingent.is_empty() && d.subtypes.is_none());
        // The reply names the field written as it is named.
        let p = json!({"layer": id, "field": "LON", "property": "x", "unit": "deg", "scope": "all", "overwrite": true});
        assert_eq!(s.run("edit.calculateGeometry", &p).unwrap()["field"], "Lon");
        // No twin: a class on the deleted field moves to Default's, as before, and now says so.
        let l = s.map_mut().layer_mut(id).unwrap();
        l.labels.default.field = "code".into();
        let mut other = l.labels.default.clone();
        other.name = "Other".into();
        other.field = "Lon".into();
        l.labels.classes.push(other);
        let mark = s.notice_mark();
        s.run("edit.deleteField", &json!({"layer": id, "field": "Lon"})).unwrap();
        assert_eq!(s.map().layer(id).unwrap().labels.classes[0].field, "code");
        let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert_eq!(said, ["twins: its label class Other used the deleted field Lon, so it labels field code"]);
    }

    /// An attribute rule or the renderer's class expression that read a deleted field is removed and
    /// said, judged by the field it read before the deletion: with fields `Pop` and `pop`, `pop`
    /// reads `Pop`, and deleting `Pop` would otherwise leave it reading `pop` (#1955). One that
    /// read another field is kept, and nothing is said.
    #[test]
    fn a_deleted_case_twin_takes_the_rules_and_classes_that_read_it() {
        for (fields, deleted, read) in [(["Pop", "pop", "n"], "Pop", true), (["Pop", "a", "n"], "a", false)] {
            let mut s = Session::new(crate::Project::default());
            let mut ds = Dataset::new("twins", GeometryType::Point, fields.map(|f| Field::new(f, FieldType::Double)).to_vec());
            ds.push(
                Some(Geometry::Point(rustgis_data::Coord::new(3.0, 4.0))),
                vec![Value::Float(5.0), Value::Float(0.0), Value::Float(1.0)],
            );
            let id = s.map_mut().add_dataset(ds);
            s.run("data.attributeRule", &json!({"layer": id, "name": "big", "kind": "constraint", "field": "n", "expression": "pop > 1"}))
                .unwrap();
            s.run(
                "data.attributeRule",
                &json!({"layer": id, "name": "twice", "kind": "calculation", "field": "n", "expression": "pop * 2"}),
            )
            .unwrap();
            s.run("layer.symbology", &json!({"layer": id, "type": "unique", "expression": "pop * 2"})).unwrap();
            let mark = s.notice_mark();
            let reply = s.run("edit.deleteField", &json!({"layer": id, "field": deleted})).unwrap();
            let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
            let l = s.map().layer(id).unwrap();
            let rules: Vec<&str> = l.design.rules.iter().map(|r| r.name.as_str()).collect();
            if read {
                assert_eq!(reply["rulesRemoved"], 2, "{said:?}");
                assert!(rules.is_empty(), "{rules:?}");
                assert_eq!(l.renderer.expression(), None);
                for part in [
                    "twins: deleting field Pop removed 2 attribute rule(s) that used it or no longer read: big, twice",
                    "its classes read the deleted field Pop, so it is drawn with a single symbol",
                ] {
                    assert!(said.iter().any(|n| n.contains(part)), "{part}: {said:?}");
                }
            } else {
                assert_eq!(reply["rulesRemoved"], 0, "{said:?}");
                assert_eq!(rules, ["big", "twice"]);
                assert_eq!(l.renderer.expression(), Some("pop * 2"));
                assert!(said.iter().all(|n| !n.contains("deleted field")), "{said:?}");
            }
        }
    }

    /// Interpolation reads its field once and keeps no name, so it takes the field named exactly,
    /// else the only one so named ignoring case; a name matching twins but neither exactly is
    /// refused (#1955).
    #[test]
    fn interpolation_takes_the_exact_field() {
        let mut s = Session::new(crate::Project::default());
        let fields = ["Val", "val", "Other"].map(|f| Field::new(f, FieldType::Double)).to_vec();
        let mut ds = Dataset::new("twins", GeometryType::Point, fields);
        for at in [(1.0, 1.0), (2.0, 3.0), (4.0, 2.0)] {
            ds.push(
                Some(Geometry::Point(rustgis_data::Coord::new(at.0, at.1))),
                vec![Value::Float(1.0), Value::Float(7.0), Value::Float(4.0)],
            );
        }
        let id = s.map_mut().add_dataset(ds);
        let surface = |s: &mut Session, field: &str| -> Result<(f32, f32), String> {
            let r = s.run("analysis.interpolate", &json!({"layer": id, "field": field, "cellSize": 0.5}))?;
            let layer = r["layer"].as_u64().and_then(|l| u32::try_from(l).ok()).ok_or("no layer")?;
            let raster = s
                .map()
                .layer(layer)
                .and_then(|l| l.raster.as_ref())
                .and_then(|r| r.preview_ok("the editing path checks for in-place rasters before using pixels").cloned())
                .ok_or("no raster")?;
            let band = raster.bands.first().ok_or("no band")?;
            let finite = || band.data.iter().copied().filter(|v| v.is_finite());
            Ok((finite().fold(f32::INFINITY, f32::min), finite().fold(f32::NEG_INFINITY, f32::max)))
        };
        assert_eq!(surface(&mut s, "val"), Ok((7.0, 7.0)));
        assert_eq!(surface(&mut s, "Val"), Ok((1.0, 1.0)));
        assert_eq!(surface(&mut s, "OTHER"), Ok((4.0, 4.0)));
        let error = surface(&mut s, "VAL").unwrap_err();
        assert!(error.contains("is ambiguous: case-insensitive collision between 'Val' and 'val'"), "{error}");
    }

    /// A report never takes a case twin's name: report.field and report.new refuse one given, and
    /// report.new and report.autofill filling a report in leave twins out, said. One stored already
    /// (by an older project) can still be removed, matched against what is stored (#1955).
    #[test]
    fn a_reports_twin_names_are_refused_but_can_be_removed() {
        let mut s = Session::new(crate::Project::default());
        let fields = ["Name", "name", "code"].map(|f| Field::new(f, FieldType::Double)).to_vec();
        let mut ds = Dataset::new("twins", GeometryType::Point, fields);
        ds.push(Some(Geometry::Point(rustgis_data::Coord::new(3.0, 4.0))), vec![Value::Float(1.0), Value::Float(2.0), Value::Float(3.0)]);
        s.map_mut().add_dataset(ds);
        let twin = "ignoring case, and a report reads its field by name ignoring case";
        let error = s.run("report.new", &json!({"layer": "twins", "name": "A", "fields": ["name"]})).unwrap_err();
        assert!(error.contains(twin), "{error}");
        assert!(s.project.reports.is_empty());
        let left_out = |report: &str| {
            format!(
                "{report}: fields named the same but for case are left out (Name, name): a report reads its field by name ignoring case, so it would use the first"
            )
        };
        // Filled in: the twins left out, and said.
        let mark = s.notice_mark();
        s.run("report.new", &json!({"layer": "twins", "name": "R"})).unwrap();
        assert_eq!(s.project.reports[0].fields, ["code"]);
        assert!(s.notices_since(mark).iter().any(|n| n.text == left_out("R")), "{:?}", s.notices_since(mark));
        s.project.reports[0].fields.clear();
        let mark = s.notice_mark();
        s.run("report.autofill", &json!({"report": "R"})).unwrap();
        assert_eq!(s.project.reports[0].fields, ["code"]);
        assert!(s.notices_since(mark).iter().any(|n| n.text == left_out("R")), "{:?}", s.notices_since(mark));
        let error = s.run("report.field", &json!({"report": "R", "field": "name"})).unwrap_err();
        assert!(error.contains(twin), "{error}");
        assert_eq!(s.project.reports[0].fields, ["code"]);
        // Entries an older project stored with a twin's name: removed by it.
        let r = &mut s.project.reports[0];
        r.fields.push("name".into());
        r.groups.push("name".into());
        r.stats.push(rustgis_map::report::Stat { field: "name".into(), kind: rustgis_map::report::StatKind::Sum });
        s.run("report.field", &json!({"report": "R", "field": "name", "remove": true})).unwrap();
        s.run("report.group", &json!({"report": "R", "field": "name", "remove": true})).unwrap();
        s.run("report.statistics", &json!({"report": "R", "field": "name", "kind": "sum", "remove": true})).unwrap();
        let r = &s.project.reports[0];
        assert!(r.fields == ["code"] && r.groups.is_empty() && r.stats.is_empty(), "{:?} {:?} {}", r.fields, r.groups, r.stats.len());
        // Without twins, a report fills itself in as before, and says nothing of twins.
        let clean = Dataset::new("clean", GeometryType::Point, vec![Field::new("a", FieldType::Double)]);
        s.map_mut().add_dataset(clean);
        let mark = s.notice_mark();
        s.run("report.new", &json!({"layer": "clean", "name": "C"})).unwrap();
        s.run("report.autofill", &json!({"report": "C"})).unwrap();
        assert_eq!(s.project.reports[1].fields, ["a"]);
        assert!(s.notices_since(mark).iter().all(|n| !n.text.contains("same but for case")), "{:?}", s.notices_since(mark));
    }

    /// A report filled in from a layer with many twins names the first 20 it leaves out and counts
    /// the rest (#1955).
    #[test]
    fn a_reports_twins_left_out_are_named_up_to_a_limit() {
        let mut s = Session::new(crate::Project::default());
        let mut fields: Vec<Field> =
            (0..25).flat_map(|i| [format!("T{i}"), format!("t{i}")]).map(|n| Field::new(&n, FieldType::Double)).collect();
        fields.push(Field::new("code", FieldType::Double));
        s.map_mut().add_dataset(Dataset::new("twins", GeometryType::Point, fields));
        let mark = s.notice_mark();
        s.run("report.new", &json!({"layer": "twins", "name": "R"})).unwrap();
        assert_eq!(s.project.reports[0].fields, ["code"]);
        let named: Vec<String> = (0..10).flat_map(|i| [format!("T{i}"), format!("t{i}")]).collect();
        let notice = format!(
            "R: fields named the same but for case are left out ({}, and 30 more): a report reads its field by name ignoring case, so it would use the first",
            named.join(", ")
        );
        assert!(s.notices_since(mark).iter().any(|n| n.text == notice), "{:?}", s.notices_since(mark));
    }

    /// A layer of 64 fields without twins and `Pop`, `pop`: the report lists the 64, says it lists
    /// the first 64 of the layer's 66, and that the twins are left out. Removing an entry the report
    /// doesn't hold is an error naming it (#1955).
    #[test]
    fn a_full_report_says_both_what_it_cut_and_its_twins() {
        let wide = |s: &mut Session, clean: usize, name: &str| {
            let mut fields: Vec<Field> = (0..clean).map(|i| Field::new(format!("f{i}"), FieldType::Double)).collect();
            fields.extend(["Pop", "pop"].map(|n| Field::new(n, FieldType::Double)));
            s.map_mut().add_dataset(Dataset::new(name, GeometryType::Point, fields));
        };
        let mut s = Session::new(crate::Project::default());
        // 64 fields without twins fit: only the twins are said.
        wide(&mut s, 64, "fits");
        let mark = s.notice_mark();
        s.run("report.new", &json!({"layer": "fits", "name": "F"})).unwrap();
        let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert!(said.iter().all(|n| !n.contains("the first 64")), "{said:?}");
        assert!(said.iter().any(|n| n.starts_with("F: fields named the same but for case are left out (Pop, pop)")), "{said:?}");
        // 66 without twins don't: both are said, with the count of fields a report may take.
        wide(&mut s, 66, "wide");
        let mark = s.notice_mark();
        s.run("report.new", &json!({"layer": "wide", "name": "R"})).unwrap();
        assert_eq!(s.project.reports[1].fields.len(), 64);
        let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert!(said.iter().any(|n| n == "R: the report lists the first 64 of the layer's 66 fields without a case twin"), "{said:?}");
        assert!(said.iter().any(|n| n.starts_with("R: fields named the same but for case are left out (Pop, pop)")), "{said:?}");
        let mark = s.notice_mark();
        s.run("report.autofill", &json!({"report": "R"})).unwrap();
        let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert!(said.iter().any(|n| n == "R: the first 64 of the layer's 66 fields without a case twin are filled in"), "{said:?}");
        assert!(said.iter().any(|n| n.contains("(Pop, pop)")), "{said:?}");
        // Nothing to remove: refused, naming it; there to remove: removed.
        for (command, extra, error) in [
            ("report.field", json!({}), "the report has no field 'nope'"),
            ("report.group", json!({}), "the report has no group 'nope'"),
            ("report.statistics", json!({"kind": "sum"}), "the report has no sum statistic of 'nope'"),
        ] {
            let mut p = json!({"report": "R", "field": "nope", "remove": true});
            for (k, v) in extra.as_object().unwrap() {
                p[k] = v.clone();
            }
            assert_eq!(s.run(command, &p).unwrap_err(), error);
        }
        s.run("report.field", &json!({"report": "R", "field": "f0", "remove": true})).unwrap();
        assert_eq!(s.project.reports[1].fields.len(), 63);
    }

    /// A size by field or diagram set again over the field it already reads keeps reading it, twin
    /// or not; a twin's name newly given is refused (#1955).
    #[test]
    fn a_mapping_set_again_keeps_its_twin_field() {
        let mut s = Session::new(crate::Project::default());
        let fields = ["X", "x", "n", "code"].map(|f| Field::new(f, FieldType::Double)).to_vec();
        let mut ds = Dataset::new("twins", GeometryType::Point, fields);
        for (i, at) in [(1.0, 1.0), (2.0, 3.0), (4.0, 2.0)].into_iter().enumerate() {
            let v = Value::Float(i as f64 + 1.0);
            ds.push(Some(Geometry::Point(rustgis_data::Coord::new(at.0, at.1))), vec![v.clone(), v.clone(), v.clone(), Value::Float(1.0)]);
        }
        let id = s.map_mut().add_dataset(ds);
        s.run("layer.symbology", &json!({"layer": id, "type": "unique", "field": "code"})).unwrap();
        s.run("layer.sizeBy", &json!({"layer": id, "field": "n"})).unwrap();
        s.run("layer.diagram", &json!({"layer": id, "kind": "pie", "fields": ["n"]})).unwrap();
        // As an older project stored them: on the twin name `x`.
        let l = s.map_mut().layer_mut(id).unwrap();
        if let Some(b) = &mut l.size_by {
            b.field = "x".into();
        }
        if let Some(d) = &mut l.diagram {
            d.categories.iter_mut().for_each(|c| c.field = "x".into());
        }
        // The Symbology pane sends the mapping's own field back with it (which is then stored as
        // the field it reads is named), and a change of range alone sends none.
        s.run("layer.sizeBy", &json!({"layer": id, "field": "x", "min": 3, "max": 8})).unwrap();
        s.run("layer.sizeBy", &json!({"layer": id, "min": 2, "max": 9})).unwrap();
        s.run("layer.diagram", &json!({"layer": id, "kind": "bar", "fields": ["x"]})).unwrap();
        let l = s.map().layer(id).unwrap();
        assert_eq!(l.size_by.as_ref().map(|b| (b.min, b.max)), Some((2.0, 9.0)));
        assert_eq!(l.diagram.as_ref().map(|d| d.categories.len()), Some(1));
        // The mapping is now stored as `X`: `X` again is the same mapping; `x` is a name given,
        // which would read `X` whichever was meant: refused.
        s.run("layer.sizeBy", &json!({"layer": id, "field": "X", "min": 2, "max": 9})).unwrap();
        for (command, p) in [
            ("layer.sizeBy", json!({"layer": id, "field": "x"})),
            ("layer.diagram", json!({"layer": id, "kind": "pie", "fields": ["n", "X"]})),
        ] {
            let error = s.run(command, &p).unwrap_err();
            assert!(error.contains("names 'X' and 'x' ignoring case"), "{command}: {error}");
        }
        // Read ahead: not for a twin's name newly given.
        assert!(crate::cmd::layer::size_by_ahead(&s, &json!({"layer": id, "field": "x"})).is_none());
        assert!(crate::cmd::layer::size_by_ahead(&s, &json!({"layer": id, "field": "X"})).is_none());
        // Without twins, any spelling is the field.
        let mut ds = Dataset::new("plain", GeometryType::Point, ["v", "code"].map(|f| Field::new(f, FieldType::Double)).to_vec());
        ds.push(Some(Geometry::Point(rustgis_data::Coord::new(1.0, 1.0))), vec![Value::Float(1.0), Value::Float(1.0)]);
        let plain = s.map_mut().add_dataset(ds);
        s.run("layer.symbology", &json!({"layer": plain, "type": "unique", "field": "code"})).unwrap();
        s.run("layer.sizeBy", &json!({"layer": plain, "field": "v", "min": 0, "max": 10})).unwrap();
        s.run("layer.sizeBy", &json!({"layer": plain, "field": "V", "min": 0, "max": 10})).unwrap();
    }

    /// Other settings kept by a field's name take a case twin's name only as they store it
    /// already: marker rotation, a label class's field and a report's sort refuse it newly given,
    /// and a layer without twins is as before (#1955).
    #[test]
    fn settings_kept_by_name_refuse_a_twin_given_anew() {
        let mut s = Session::new(crate::Project::default());
        let mut ds = Dataset::new("twins", GeometryType::Point, ["X", "x", "v", "code"].map(|f| Field::new(f, FieldType::Double)).to_vec());
        ds.push(Some(Geometry::Point(rustgis_data::Coord::new(1.0, 1.0))), vec![Value::Float(1.0); 4]);
        let id = s.map_mut().add_dataset(ds);
        s.run("report.new", &json!({"layer": "twins", "name": "R", "fields": ["v"]})).unwrap();
        for (command, p) in [
            ("layer.markerRotation", json!({"layer": id, "field": "x"})),
            ("labels.field", json!({"layer": id, "field": "x"})),
            ("report.new", json!({"layer": "twins", "name": "S", "fields": ["v"], "sort": "x"})),
            ("report.update", json!({"report": "R", "sort": "X"})),
        ] {
            let error = s.run(command, &p).unwrap_err();
            assert!(error.contains("names 'X' and 'x' ignoring case"), "{command}: {error}");
        }
        // As stored already (an older project): set again, kept.
        let l = s.map_mut().layer_mut(id).unwrap();
        l.marker_rotation = Some(rustgis_map::MarkerRotation { field: "x".into(), counterclockwise: false });
        l.labels.default.field = "x".into();
        s.project.reports[0].sort = Some("x".into());
        s.run("layer.markerRotation", &json!({"layer": id, "field": "x", "counterclockwise": true})).unwrap();
        s.run("labels.field", &json!({"layer": id, "field": "x"})).unwrap();
        s.run("report.update", &json!({"report": "R", "sort": "x"})).unwrap();
        // Without twins, as before.
        s.run("layer.markerRotation", &json!({"layer": id, "field": "V"})).unwrap();
        s.run("labels.field", &json!({"layer": id, "field": "V"})).unwrap();
        s.run("report.update", &json!({"report": "R", "sort": "V"})).unwrap();
        assert_eq!(s.project.reports[0].sort.as_deref(), Some("v"));
    }

    #[test]
    fn report_field_reference_codes_preserve_state_and_binding_order() {
        use crate::cmd::InputSource;
        use rustgis_data::error::ErrorCode;
        use rustgis_map::report::{ReportChart, Section, Stat, StatKind};

        let fixture = || {
            let mut s = Session::new(crate::Project::default());
            for name in ["twins", "related"] {
                let mut ds = Dataset::new(name, GeometryType::Point, ["X", "x", "v"].map(|f| Field::new(f, FieldType::Double)).to_vec());
                ds.push(Some(Geometry::Point(rustgis_data::Coord::new(1.0, 1.0))), vec![Value::Float(1.0); 3]);
                s.map_mut().add_dataset(ds);
            }
            s.run(
                "data.relate",
                &json!({"name": "Link", "origin": "twins", "originKey": "v", "destination": "related", "destinationKey": "v"}),
            )
            .unwrap();
            s.run("report.new", &json!({"layer": "twins", "name": "R", "fields": ["v"]})).unwrap();
            s.run("report.update", &json!({"title": "Undo this"})).unwrap();
            s.run("edit.undo", &json!({})).unwrap();
            assert!(s.can_undo() && s.can_redo());
            s
        };
        let standing = |s: &Session| {
            let history =
                |steps: &[crate::Step]| steps.iter().map(|step| json!([step.0, step.1, step.2, step.3, step.4])).collect::<Vec<_>>();
            json!({"project": s.project, "reportInstances": s.project.reports.iter().map(|r| r.instance_id()).collect::<Vec<_>>(),
                "activeReport": s.active_report, "activeLayer": s.active_layer, "activeLayout": s.active_layout,
                "state": s.state, "saved": s.saved_state(), "dirty": s.dirty(), "undo": history(&s.undo), "redo": history(&s.redo)})
        };
        let mut observed = Vec::new();
        let mut expected = Vec::new();
        for (command, bad, good, stored) in [
            ("report.field", json!({"field": "gone"}), json!({"field": "V"}), false),
            ("report.statistics", json!({"field": "gone"}), json!({"field": "V"}), false),
            ("report.group", json!({"field": "gone"}), json!({"field": "V"}), false),
            ("report.new", json!({"layer": "twins", "fields": ["gone"]}), json!({"layer": "twins", "fields": ["V"]}), false),
            (
                "report.new",
                json!({"layer": "twins", "groups": ["gone"]}),
                json!({"layer": "twins", "fields": ["v"], "groups": ["V"]}),
                false,
            ),
            ("report.new", json!({"layer": "twins", "sort": "gone"}), json!({"layer": "twins", "fields": ["v"], "sort": "V"}), false),
            ("report.update", json!({"name": "Changed", "sort": "gone"}), json!({"sort": "V"}), false),
            ("report.update", json!({"name": "Changed", "sort": "gone"}), json!({"sort": "V"}), true),
            (
                "report.subreport",
                json!({"relationship": "Link", "fields": ["gone"]}),
                json!({"relationship": "Link", "fields": ["V"]}),
                false,
            ),
            ("report.dynamicPicture", json!({"field": "gone"}), json!({"field": "V"}), false),
            ("report.attachments", json!({"field": "gone"}), json!({"field": "V"}), false),
            ("report.chart", json!({"category": "gone", "value": "also gone"}), json!({"category": "V"}), false),
            ("report.chart", json!({"category": "v", "value": "gone"}), json!({"category": "V", "value": "V"}), false),
            ("report.dynamicPicture", json!({"field": "gone"}), json!({"field": "V"}), true),
            ("report.attachments", json!({"field": "gone"}), json!({"field": "V"}), true),
            ("report.chart", json!({"category": "gone"}), json!({"category": "V"}), true),
            ("report.chart", json!({"category": "v", "value": "gone"}), json!({"category": "V", "value": "V"}), true),
        ] {
            let mut s = fixture();
            if stored {
                let r = &mut s.project.reports[0];
                r.sort = Some("gone".into());
                r.picture_field = Some("gone".into());
                r.attachments_field = Some("gone".into());
                r.chart = Some(ReportChart { category: "gone".into(), value: Some("gone".into()) });
            } else {
                s.mark_saved();
            }
            let before = standing(&s);
            let layer = if command == "report.subreport" { "related" } else { "twins" };
            let detail = if command == "report.update" { "no field 'gone'".to_string() } else { format!("'{layer}' has no field 'gone'") };
            let spec = s.registry.get(command).copied().unwrap();
            let bound = spec.inputs.unwrap()(&s.input_context(), &bad);
            let binds_field = matches!(command, "report.dynamicPicture" | "report.attachments")
                || (command == "report.chart" && bad["category"] == "gone");
            if binds_field {
                let error = bound.err().unwrap();
                assert_eq!(rustgis_data::error::Fail::from_legacy(error.as_str()).body(), detail);
                observed.push(error);
                expected.push(ErrorCode::FieldNotFound.message(&detail));
            } else {
                assert!(bound.is_ok(), "{command}: handler-only field lookup");
            }
            assert_eq!(standing(&s), before);
            let error = s.run_detailed(command, &bad).unwrap_err();
            assert_eq!(rustgis_data::error::Fail::from_legacy(error.message()).body(), detail);
            assert_eq!(standing(&s), before, "{command}: {bad}");
            observed.push(error.message().to_string());
            expected.push(ErrorCode::FieldNotFound.message(detail));
            s.run(command, &good).unwrap();
            let r = &s.project.reports[s.active_report.unwrap()];
            match command {
                "report.field" | "report.new" => {
                    assert_eq!(r.fields, ["v"]);
                    if good.get("groups").is_some() {
                        assert_eq!(r.groups, ["v"]);
                    }
                    if good.get("sort").is_some() {
                        assert_eq!(r.sort.as_deref(), Some("v"));
                    }
                }
                "report.statistics" => assert_eq!(r.stats, [Stat { field: "v".into(), kind: StatKind::Sum }]),
                "report.group" => assert_eq!(r.groups, ["v"]),
                "report.update" => assert_eq!(r.sort.as_deref(), Some("v")),
                "report.dynamicPicture" => assert_eq!(r.picture_field.as_deref(), Some("v")),
                "report.attachments" => assert_eq!(r.attachments_field.as_deref(), Some("v")),
                "report.chart" => {
                    assert_eq!(r.chart, Some(ReportChart { category: "v".into(), value: good.get("value").map(|_| "v".into()) }))
                }
                _ => {
                    assert_eq!(command, "report.subreport");
                    assert_eq!(r.sections, [Section::Subreport { relationship: "Link".into(), fields: vec!["v".into()] }])
                }
            }
        }
        let mut s = fixture();
        let before = standing(&s);
        for (command, p, detail) in [
            ("report.field", json!({}), "field is required"),
            ("report.field", json!({"field": null}), "field is required"),
            ("report.field", json!({"field": false}), "field is required"),
            ("report.new", json!({"layer": "twins", "fields": [false], "sort": "gone"}), "fields are field names"),
            ("report.statistics", json!({"field": "gone", "kind": "bad"}), "unknown statistic 'bad'"),
            ("report.subreport", json!({"relationship": "missing", "fields": ["gone"]}), "no relationship 'missing'"),
            ("report.field", json!({"report": "missing", "field": "gone"}), "no report named 'missing'"),
        ] {
            let error = s.run(command, &p).unwrap_err();
            assert_eq!(error, detail);
            assert_ne!(ErrorCode::from_message(&error), Some(ErrorCode::FieldNotFound));
            assert_eq!(standing(&s), before);
        }
        for (command, p) in [
            ("report.field", json!({"field": "X"})),
            ("report.update", json!({"sort": "X"})),
            ("report.dynamicPicture", json!({"field": "X"})),
            ("report.chart", json!({"category": "X", "value": "gone"})),
        ] {
            let error = s.run(command, &p).unwrap_err();
            assert!(error.contains("names 'X' and 'x' ignoring case"), "{error}");
            assert_ne!(ErrorCode::from_message(&error), Some(ErrorCode::FieldNotFound));
            assert_eq!(standing(&s), before);
        }
        // Clearing absent optional fields still works even when the report's layer is gone.
        s.project.reports[0].layer = "missing".into();
        for p in [json!({}), json!({"field": null, "category": null})] {
            for command in ["report.dynamicPicture", "report.attachments", "report.chart"] {
                let spec = s.registry.get(command).copied().unwrap();
                assert!(spec.inputs.unwrap()(&s.input_context(), &p).is_ok());
                s.run(command, &p).unwrap();
            }
        }
        let r = &s.project.reports[0];
        assert_eq!((&r.picture_field, &r.attachments_field, &r.chart), (&None, &None, &None));
        // Last: the old producers reach this assertion after state, detail, binding and retry controls.
        assert_eq!(observed, expected);
    }

    /// A twin's name a setting stores already is kept only by that setting: a label class's own,
    /// not another class's, and a report's own chart, picture and attachments fields; a twin's
    /// name given anew is refused (#1955).
    #[test]
    fn a_stored_twin_name_is_kept_only_by_its_own_setting() {
        let mut s = Session::new(crate::Project::default());
        let mut ds = Dataset::new("twins", GeometryType::Point, ["X", "x", "v"].map(|f| Field::new(f, FieldType::Double)).to_vec());
        ds.push(Some(Geometry::Point(rustgis_data::Coord::new(1.0, 1.0))), vec![Value::Float(1.0); 3]);
        let id = s.map_mut().add_dataset(ds);
        s.run("labels.class.add", &json!({"layer": id, "name": "A"})).unwrap();
        s.run("labels.class.add", &json!({"layer": id, "name": "B"})).unwrap();
        s.run("report.new", &json!({"layer": "twins", "name": "R", "fields": ["v"]})).unwrap();
        // As an older project stored them.
        let l = s.map_mut().layer_mut(id).unwrap();
        l.labels.class_mut("A").unwrap().field = "x".into();
        let r = &mut s.project.reports[0];
        (r.picture_field, r.attachments_field) = (Some("x".into()), Some("x".into()));
        r.chart = Some(rustgis_map::report::ReportChart { category: "x".into(), value: Some("x".into()) });
        let twin = |error: String| assert!(error.contains("names 'X' and 'x' ignoring case"), "{error}");
        // Another class's stored name is a name given anew to B.
        twin(s.run("labels.field", &json!({"layer": id, "class": "B", "field": "x"})).unwrap_err());
        s.run("labels.field", &json!({"layer": id, "class": "A", "field": "x"})).unwrap();
        assert_eq!(s.map().layer(id).unwrap().labels.class("A").map(|c| c.field.as_str()), Some("x"), "kept as stored");
        // The report's own, sent again as stored: kept.
        s.run("report.dynamicPicture", &json!({"report": "R", "field": "x"})).unwrap();
        s.run("report.attachments", &json!({"report": "R", "field": "x"})).unwrap();
        s.run("report.chart", &json!({"report": "R", "category": "x", "value": "x"})).unwrap();
        let r = &s.project.reports[0];
        assert_eq!((r.picture_field.as_deref(), r.attachments_field.as_deref()), (Some("x"), Some("x")));
        assert_eq!(r.chart.as_ref().map(|c| (c.category.as_str(), c.value.as_deref())), Some(("x", Some("x"))));
        // The other twin's name, given anew: refused.
        twin(s.run("report.dynamicPicture", &json!({"report": "R", "field": "X"})).unwrap_err());
        twin(s.run("report.attachments", &json!({"report": "R", "field": "X"})).unwrap_err());
        twin(s.run("report.chart", &json!({"report": "R", "category": "X"})).unwrap_err());
        twin(s.run("report.chart", &json!({"report": "R", "category": "x", "value": "X"})).unwrap_err());
        // A stored name the layer no longer has: refused, and left as it is.
        let r = &mut s.project.reports[0];
        (r.picture_field, r.attachments_field) = (Some("gone".into()), Some("gone".into()));
        r.chart = Some(rustgis_map::report::ReportChart { category: "gone".into(), value: None });
        for (command, p) in [
            ("report.dynamicPicture", json!({"report": "R", "field": "gone"})),
            ("report.attachments", json!({"report": "R", "field": "gone"})),
            ("report.chart", json!({"report": "R", "category": "gone"})),
        ] {
            let error = s.run(command, &p).unwrap_err();
            assert!(error.contains("has no field 'gone'"), "{command}: {error}");
        }
        s.map_mut().layer_mut(id).unwrap().labels.class_mut("A").unwrap().field = "gone".into();
        assert!(s.run("labels.field", &json!({"layer": id, "class": "A", "field": "gone"})).unwrap_err().contains("no field named 'gone'"));
        s.project.reports[0].sort = Some("gone".into());
        assert!(s.run("report.update", &json!({"report": "R", "sort": "gone"})).unwrap_err().contains("no field 'gone'"));
        let r = &s.project.reports[0];
        assert_eq!(
            (r.picture_field.as_deref(), r.attachments_field.as_deref(), r.sort.as_deref()),
            (Some("gone"), Some("gone"), Some("gone"))
        );
        assert_eq!(r.chart.as_ref().map(|c| c.category.as_str()), Some("gone"));
        assert_eq!(s.map().layer(id).unwrap().labels.class("A").map(|c| c.field.as_str()), Some("gone"));
        // Without its layer, a report's stored sort set again with another change is left as it is.
        s.project.reports[0].layer = "missing".into();
        s.run("report.update", &json!({"report": "R", "name": "R2", "sort": "gone"})).unwrap();
        assert_eq!((s.project.reports[0].name.as_str(), s.project.reports[0].sort.as_deref()), ("R2", Some("gone")));
        // Without a twin, a class's own name sent in another case is spelled as the field is.
        s.map_mut().layer_mut(id).unwrap().labels.class_mut("A").unwrap().field = "V".into();
        s.run("labels.field", &json!({"layer": id, "class": "A", "field": "V"})).unwrap();
        assert_eq!(s.map().layer(id).unwrap().labels.class("A").map(|c| c.field.as_str()), Some("v"));
    }

    /// A template's defaults leave out the fields with a case twin, and say which, rather than
    /// refusing the template (From Selection sends every field); without twins, all are kept and
    /// nothing is said (#1955).
    #[test]
    fn a_template_leaves_out_twin_defaults() {
        for (fields, twins) in [(["Pop", "pop", "n"], true), (["Pop", "a", "n"], false)] {
            let mut s = Session::new(crate::Project::default());
            let ds = Dataset::new("t", GeometryType::Point, fields.map(|f| Field::new(f, FieldType::Double)).to_vec());
            let id = s.map_mut().add_dataset(ds);
            let defaults: serde_json::Map<String, Json> = fields.iter().map(|f| (f.to_string(), json!(1))).collect();
            let mark = s.notice_mark();
            s.run("edit.template", &json!({"layer": id, "name": "T", "defaults": defaults})).unwrap();
            let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
            let kept: Vec<String> = s.map().layer(id).unwrap().design.templates[0].defaults.iter().map(|(f, _)| f.clone()).collect();
            if twins {
                assert_eq!(kept, ["n"]);
                assert!(
                    said.iter().any(|n| n.starts_with("t: 2 fields named the same but for case are left out of template T (Pop, pop)")),
                    "{said:?}"
                );
            } else {
                assert_eq!(kept.len(), 3, "{kept:?}");
                assert!(said.iter().all(|n| !n.contains("left out of template")), "{said:?}");
            }
        }
        // One twin key given (the other twin left out of the defaults): said in the singular.
        let mut s = Session::new(crate::Project::default());
        let ds = Dataset::new("t", GeometryType::Point, ["Pop", "pop", "n"].map(|f| Field::new(f, FieldType::Double)).to_vec());
        let id = s.map_mut().add_dataset(ds);
        let mark = s.notice_mark();
        s.run("edit.template", &json!({"layer": id, "name": "T", "defaults": {"POP": 1, "n": 1}})).unwrap();
        let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert!(
            said.iter().any(|n| n.starts_with("t: 1 field named the same as another but for case is left out of template T (POP)")),
            "{said:?}"
        );
        // Many twins: the first named, the rest counted.
        let mut s = Session::new(crate::Project::default());
        let names: Vec<String> = (0..25).flat_map(|i| [format!("T{i}"), format!("t{i}")]).collect();
        let ds = Dataset::new("t", GeometryType::Point, names.iter().map(|f| Field::new(f, FieldType::Double)).collect());
        let id = s.map_mut().add_dataset(ds);
        let defaults: serde_json::Map<String, Json> = names.iter().map(|f| (f.clone(), json!(1))).collect();
        let mark = s.notice_mark();
        s.run("edit.template", &json!({"layer": id, "name": "T", "defaults": defaults})).unwrap();
        let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert!(
            said.iter()
                .any(|n| n.starts_with("t: 50 fields named the same but for case are left out of template T (")
                    && n.contains(", and 30 more)")),
            "{said:?}"
        );
    }

    /// Deleting the first of two twins a report on the layer named (fields, groups, statistics,
    /// sort, chart, picture and attachments) removes what named it, said once a report, as it would
    /// read the other twin; deleting the second twin, which nothing read, or a field without a
    /// twin, leaves the report as it was (#1955).
    #[test]
    fn deleting_a_field_takes_what_reports_named_it_by() {
        for (fields, deleted, read) in
            [(["Pop", "pop", "n"], "Pop", true), (["Pop", "pop", "n"], "pop", false), (["Pop", "a", "n"], "Pop", false)]
        {
            let mut s = Session::new(crate::Project::default());
            let mut ds = Dataset::new("twins", GeometryType::Point, fields.map(|f| Field::new(f, FieldType::Double)).to_vec());
            ds.push(Some(Geometry::Point(rustgis_data::Coord::new(1.0, 1.0))), vec![Value::Float(1.0); 3]);
            s.map_mut().add_dataset(ds);
            s.run("report.new", &json!({"layer": "twins", "name": "R", "fields": ["n"]})).unwrap();
            let r = &mut s.project.reports[0];
            r.fields.push("Pop".into());
            r.groups.push("Pop".into());
            r.stats.push(rustgis_map::report::Stat { field: "Pop".into(), kind: rustgis_map::report::StatKind::Sum });
            r.sort = Some("Pop".into());
            r.chart = Some(rustgis_map::report::ReportChart { category: "n".into(), value: Some("Pop".into()) });
            let mark = s.notice_mark();
            s.run("edit.deleteField", &json!({"layer": "twins", "field": deleted})).unwrap();
            let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
            let r = &s.project.reports[0];
            if read {
                assert!(r.fields == ["n"] && r.groups.is_empty() && r.stats.is_empty() && r.sort.is_none() && r.chart.is_none());
                assert!(
                    said.iter().any(|n| n == "R: it named the deleted field Pop in a field, a group, a statistic, its sort and its chart, so they are removed"),
                    "{said:?}"
                );
            } else {
                assert!(r.fields == ["n", "Pop"] && r.groups.len() == 1 && r.stats.len() == 1 && r.sort.is_some() && r.chart.is_some());
                assert!(said.iter().all(|n| !n.starts_with("R:")), "{said:?}");
            }
        }
    }

    /// A report whose layer name another map has too may be meant for that map's layer, which still
    /// has the field: deleting the first twin here keeps the report as it is, and says so; a report
    /// on another layer is left alone (#1955).
    #[test]
    fn deleting_a_twin_keeps_a_report_another_map_may_read() {
        let mut s = Session::new(crate::Project::default());
        let twins = |name: &str, fields: &[&str]| {
            let mut ds = Dataset::new(name, GeometryType::Point, fields.iter().map(|f| Field::new(*f, FieldType::Double)).collect());
            ds.push(Some(Geometry::Point(rustgis_data::Coord::new(1.0, 1.0))), vec![Value::Float(1.0); fields.len()]);
            ds
        };
        s.map_mut().add_dataset(twins("twins", &["Pop", "pop", "n"]));
        s.map_mut().add_dataset(twins("other", &["Pop", "n"]));
        for (report, layer) in [("R", "twins"), ("O", "other")] {
            s.run("report.new", &json!({"layer": layer, "name": report, "fields": ["n"]})).unwrap();
        }
        for r in &mut s.project.reports {
            r.fields.push("Pop".into());
            r.sort = Some("Pop".into());
        }
        s.run("map.new", &json!({"name": "Second"})).unwrap();
        s.map_mut().add_dataset(twins("twins", &["Pop", "n"]));
        s.run("map.activate", &json!({"name": "Map"})).unwrap();
        let mark = s.notice_mark();
        s.run("edit.deleteField", &json!({"layer": "twins", "field": "Pop"})).unwrap();
        let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        for r in &s.project.reports {
            assert!(r.fields == ["n", "Pop"] && r.sort.as_deref() == Some("Pop"), "{}: {:?}", r.name, r.fields);
        }
        assert!(
            said.iter().any(|n| n
                == "R: it names the deleted field Pop, which on this map it would read as its twin; another map has a layer named twins too, so the report is kept as it is"),
            "{said:?}"
        );
        assert!(said.iter().all(|n| !n.starts_with("O:")), "{said:?}");
    }

    /// Deleting a field removes the label class clauses that read it and would go on to read its
    /// twin, said: with fields `Pop` and `pop`, `pop > 1` reads `Pop`, and deleting `Pop` would
    /// otherwise leave it reading `pop`. A clause that read another field is kept, and nothing is
    /// said; one on a deleted field without a twin stays, no longer reading, as before (#1955).
    #[test]
    fn a_deleted_field_takes_the_label_clauses_that_read_it() {
        for (fields, deleted, read) in
            [(["Pop", "pop", "n"], "Pop", true), (["Pop", "a", "n"], "a", false), (["Pop", "a", "n"], "Pop", false)]
        {
            let mut s = Session::new(crate::Project::default());
            let mut ds = Dataset::new("twins", GeometryType::Point, fields.map(|f| Field::new(f, FieldType::Double)).to_vec());
            ds.push(
                Some(Geometry::Point(rustgis_data::Coord::new(3.0, 4.0))),
                vec![Value::Float(5.0), Value::Float(0.0), Value::Float(1.0)],
            );
            let id = s.map_mut().add_dataset(ds);
            let l = s.map_mut().layer_mut(id).unwrap();
            l.labels.default.field = "n".into();
            let mut big = l.labels.default.clone();
            big.name = "Big".into();
            big.where_ = Some("pop > 1".into());
            l.labels.classes.push(big);
            let mark = s.notice_mark();
            s.run("edit.deleteField", &json!({"layer": id, "field": deleted})).unwrap();
            let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
            let class = &s.map().layer(id).unwrap().labels.classes[0];
            let (clause, visible) = (class.where_.clone(), class.visible);
            if read {
                assert_eq!((clause.as_deref(), visible), (Some("pop > 1"), false));
                assert!(
                    said.iter()
                        .any(|n| n == "twins: the clause of its label class Big read the deleted field Pop, so the class is turned off"),
                    "{said:?}"
                );
            } else {
                // Kept: reading another field, or (no twin) no longer reading, as before.
                assert_eq!((clause.as_deref(), visible), (Some("pop > 1"), true));
                assert!(said.iter().all(|n| !n.contains("clause")), "{said:?}");
            }
        }
    }

    /// What a layer keeps by a field's name (a diagram, a size, a report) is
    /// refused on a field with a case twin; a text field with subtype defaults or a calculation rule
    /// on it doesn't become dates; deleting a field says what its data design lost; and an
    /// ambiguous attribute names the fields and asks for the exact one (#1955).
    #[test]
    fn kept_fields_refuse_case_twins_and_deletions_say_what_went() {
        let mut s = Session::new(crate::Project::default());
        let fields = vec![
            Field::new("X", FieldType::Double),
            Field::new("x", FieldType::Double),
            Field::new("code", FieldType::Integer),
            Field::new("n", FieldType::Double),
        ];
        let mut ds = Dataset::new("twins", GeometryType::Point, fields);
        for (i, at) in [(1.0, 1.0), (2.0, 3.0), (4.0, 2.0)].into_iter().enumerate() {
            let v = Value::Float(i as f64 + 1.0);
            ds.push(Some(Geometry::Point(rustgis_data::Coord::new(at.0, at.1))), vec![v.clone(), v.clone(), Value::Int(1), v]);
        }
        let id = s.map_mut().add_dataset(ds);
        s.run("layer.symbology", &json!({"layer": id, "type": "unique", "field": "code"})).unwrap();
        s.run("report.new", &json!({"layer": "twins", "name": "R", "fields": ["code"]})).unwrap();
        for (command, p) in [
            ("layer.diagram", json!({"layer": id, "kind": "pie", "fields": ["x", "n"]})),
            ("layer.sizeBy", json!({"layer": id, "field": "X"})),
            ("report.field", json!({"field": "x"})),
        ] {
            let error = s.run(command, &p).unwrap_err();
            assert!(
                error.contains("'x' names 'X' and 'x' ignoring case") || error.contains("'X' names 'X' and 'x' ignoring case"),
                "{command}: {error}"
            );
        }
        let l = s.map().layer(id).unwrap();
        assert!(l.diagram.is_none() && l.size_by.is_none());

        let mut s = Session::new(crate::Project::default());
        let fields =
            vec![Field::new("when", FieldType::Text), Field::new("other", FieldType::Text), Field::new("code", FieldType::Integer)];
        let mut ds = Dataset::new("dates", GeometryType::Point, fields);
        let text = |t: &str| Value::Text(t.into());
        ds.push(Some(Geometry::Point(rustgis_data::Coord::new(1.0, 1.0))), vec![text("2020-01-01"), text("b"), Value::Int(1)]);
        let id = s.map_mut().add_dataset(ds);
        let convert = json!({"layer": id, "field": "when", "type": "date"});
        let rule = json!({"layer": id, "name": "r", "kind": "calculation", "field": "when", "expression": "'2020-01-01'"});
        // A calculation rule writing the field keeps it text.
        s.run("data.attributeRule", &rule).unwrap();
        assert!(s.run("edit.convertField", &convert).unwrap_err().contains("calculation rule"));
        s.run("data.attributeRule", &json!({"layer": id, "name": "r", "remove": true})).unwrap();
        // So does a subtype default for it.
        let subtypes = json!({"layer": id, "field": "code", "symbolize": false, "subtypes": [{"code": 1, "name": "one", "defaults": {"when": "2020-01-01"}}]});
        s.run("data.subtypes", &subtypes).unwrap();
        assert!(s.run("edit.convertField", &convert).unwrap_err().contains("subtype defaults"));
        // Deleting it says what the design lost.
        s.run("data.attributeRule", &rule).unwrap();
        s.run("data.domain", &json!({"layer": id, "field": "when", "coded": [["2020-01-01", "day"]]})).unwrap();
        s.run("data.contingentValues", &json!({"layer": id, "name": "pair", "fields": ["when", "other"], "combos": [["2020-01-01", "b"]]}))
            .unwrap();
        let mark = s.notice_mark();
        let reply = s.run("edit.deleteField", &json!({"layer": id, "field": "when"})).unwrap();
        assert_eq!(reply["rulesRemoved"], 1);
        let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert!(
            said.contains(&"dates: its data design used the deleted field when, so it loses its domain, 1 subtype default and contingent values 'pair'".to_string()),
            "{said:?}"
        );
        assert!(
            said.contains(&"dates: deleting field when removed 1 attribute rule(s) that used it or no longer read: r".to_string()),
            "{said:?}"
        );
        let d = &s.map().layer(id).unwrap().design;
        assert!(d.domains.is_empty() && d.contingent.is_empty() && d.rules.is_empty());
        assert!(d.subtypes.as_ref().is_some_and(|st| st.subtypes.iter().all(|x| x.defaults.is_empty())));

        // An ambiguous attribute names both fields and asks for the exact name.
        let fields = vec![Field::new("Name", FieldType::Text), Field::new("name", FieldType::Text)];
        let table = s.project.add_table(Dataset::new("t", GeometryType::None, fields));
        let error = s.run("edit.addFeature", &json!({"table": table, "attributes": {"NAME": "a"}})).unwrap_err();
        assert!(error.contains("between 'Name' and 'name'; use an exact field name"), "{error}");
    }

    /// Not a number is null in a whole-number field, said as such, not past its range; a number
    /// past the range is null where it's said, and at the range's end elsewhere, as before.
    #[test]
    fn coerce_takes_not_a_number_as_null() {
        assert_eq!(coerce_cut(Value::Float(f64::NAN), FieldType::Integer), (Value::Null, Cut::NotANumber));
        assert_eq!(coerce(Value::Float(f64::NAN), FieldType::Integer), Value::Null);
        assert_eq!(coerce_cut(Value::Float(f64::INFINITY), FieldType::Integer), (Value::Null, Cut::NotFinite));
        assert_eq!(coerce(Value::Float(f64::INFINITY), FieldType::Integer), Value::Null);
        assert_eq!(coerce(Value::Float(-1e30), FieldType::Integer), Value::Int(i64::MIN));
        assert_eq!(coerce(Value::Float(0.1 + 0.2), FieldType::Double), Value::Float(0.1 + 0.2));
        // Text past the range, whole or decimal: null where it's said, at the range's end elsewhere.
        let text = |t: &str| Value::Text(t.into());
        assert_eq!(coerce_cut(text("-9223372036854775809"), FieldType::Integer), (Value::Null, Cut::Range));
        assert_eq!(coerce(text("-9223372036854775809"), FieldType::Integer), Value::Int(i64::MIN));
        assert_eq!(coerce(text("9223372036854775808"), FieldType::Integer), Value::Int(i64::MAX));
        assert_eq!(coerce(text("9223372036854775808.0"), FieldType::Integer), Value::Int(i64::MAX));
        // One notice per kind, singular or plural.
        let mut cuts = Cuts::default();
        assert!(cuts.notices("Calculate Field", "n").is_empty());
        for cut in [Cut::None, Cut::Fraction, Cut::Range, Cut::NotANumber, Cut::NotANumber] {
            cuts.add(cut);
        }
        assert_eq!(
            cuts.notices("Calculate Field", "n"),
            [
                "Calculate Field: 'n' holds whole numbers, so 1 result lost its fraction",
                "Calculate Field: 'n' is null for 1 result past the 64-bit integer range",
                "Calculate Field: 'n' is null for 2 results that aren't numbers",
            ]
        );
        cuts = Cuts::default();
        cuts.add(Cut::NotANumber);
        assert_eq!(cuts.notices("Rule", "n"), ["Rule: 'n' is null for 1 result that isn't a number"]);
        // An infinity is said as not finite, not as not a number; NaN stays not a number.
        assert_eq!(coerce_cut(Value::Float(f64::INFINITY), FieldType::Double), (Value::Null, Cut::NotFinite));
        assert_eq!(coerce_cut(text("-inf"), FieldType::Double), (Value::Null, Cut::NotFinite));
        assert_eq!(coerce_cut(text("inf"), FieldType::Integer), (Value::Null, Cut::NotFinite));
        assert_eq!(coerce_cut(Value::Float(f64::NAN), FieldType::Double), (Value::Null, Cut::NotANumber));
        assert_eq!(coerce_cut(text("NaN"), FieldType::Integer), (Value::Null, Cut::NotANumber));
        cuts = Cuts::default();
        cuts.add(Cut::NotFinite);
        cuts.add(Cut::NotFinite);
        assert_eq!(cuts.notices("Calculate Field", "d"), ["Calculate Field: 'd' is null for 2 results that aren't finite numbers"]);
    }

    /// Every form the earlier calculator read gives the same stored values through the
    /// expression language, whatever the field's type (but for the two forms whose quotes now
    /// read as the language's: `'it''s'` and `'a' || 'b'`; and whole-number arithmetic no longer
    /// writes `-0` into a text field).
    #[test]
    fn calculations_the_earlier_calculator_read_are_unchanged() {
        let mut ds = Dataset::new(
            "t",
            GeometryType::None,
            vec![
                Field::new("name", FieldType::Text),
                Field::new("pop", FieldType::Integer),
                Field::new("area", FieldType::Double),
                Field::new("Pop Est", FieldType::Integer),
                Field::new("flag", FieldType::Boolean),
                Field::new("code", FieldType::Text),
            ],
        );
        for (n, p, a, e, f, c) in [
            (
                Value::Text("Paris".into()),
                Value::Int(2_100_000),
                Value::Float(105.4),
                Value::Int(7),
                Value::Bool(true),
                Value::Text("12".into()),
            ),
            (Value::Text("".into()), Value::Int(-3), Value::Float(0.0), Value::Null, Value::Bool(false), Value::Text("x".into())),
            (Value::Null, Value::Null, Value::Null, Value::Int(0), Value::Null, Value::Null),
        ] {
            ds.push(None, vec![n, p, a, e, f, c]);
        }
        let terms = [
            "pop",
            "!pop!",
            "\"pop\"",
            "area",
            "name",
            "code",
            "flag",
            "Pop Est",
            "!Pop Est!",
            "5",
            "2.5",
            "-4",
            "0",
            "1e3",
            "'km'",
            "'7'",
            "''",
        ];
        let mut forms: Vec<String> = terms.iter().map(|t| t.to_string()).collect();
        for a in terms {
            for op in ['+', '-', '*', '/'] {
                for b in terms {
                    forms.push(format!("{a} {op} {b}"));
                    forms.push(format!("{a}{op}{b}"));
                }
            }
        }
        let mut checked = 0;
        for form in &forms {
            let Ok(old) = Calc::parse(form, &ds) else { continue };
            let new = Calculation::parse(form, &ds).unwrap_or_else(|e| panic!("{form}: {e}"));
            for ty in [FieldType::Integer, FieldType::Double, FieldType::Text, FieldType::Boolean] {
                for r in 0..ds.features.len() {
                    // Whole-number arithmetic no longer writes a negative zero.
                    let zero = |v: Value| if v == Value::Text("-0".into()) { Value::Text("0".into()) } else { v };
                    assert_eq!(zero(coerce(new.eval(&ds, r), ty)), zero(coerce(old.eval(&ds, r), ty)), "{form} as {ty:?}, row {r}");
                }
            }
            checked += 1;
        }
        assert!(checked > 1000, "{checked}");
        // The two forms that read differently now.
        let v = |e: &str| Calculation::parse(e, &ds).map(|c| c.eval(&ds, 0)).unwrap_or_default();
        assert_eq!(v("'it''s'"), Value::Text("it's".into()));
        assert_eq!(v("'a' || 'b'"), Value::Text("ab".into()));
        // What the earlier calculator couldn't do.
        assert_eq!(v("round(area * 2) || ' ' || upper(name)"), Value::Text("211 PARIS".into()));
        assert!(Calculation::parse("nosuch * 2", &ds).is_err_and(|e| e == "[error.field-not-found] no field named 'nosuch'"));
        // A number too large to represent is refused by both.
        assert!(Calculation::parse("1e999", &ds).is_err_and(|e| e.contains("too large")), "1e999");
        // A field named like a literal is still the field.
        let mut ds = Dataset::new("t", GeometryType::None, vec![Field::new("null", FieldType::Integer)]);
        ds.push(None, vec![Value::Int(4)]);
        let v = |e: &str| Calculation::parse(e, &ds).map(|c| c.eval(&ds, 0)).unwrap_or_default();
        assert_eq!(v("null + 1"), Value::Float(5.0));
        // In what only the expression language reads, the field takes quotes.
        assert_eq!(v("round(\"null\" / 3, 1)"), Value::Float(1.3));
        // Text that doesn't read the field means what it does elsewhere.
        assert_eq!(v("'it''s'"), Value::Text("it's".into()));
        assert_eq!(v("'a' || 'b'"), Value::Text("ab".into()));
    }

    /// Calculate Field's preview (#2817) is what the run writes in each row, as the field holds
    /// it, with what writing it loses; the expression's error is the check's.
    #[test]
    fn a_calculation_preview_is_what_the_run_writes() {
        let fields = vec![
            Field::new("n", FieldType::Double),
            Field::new("whole", FieldType::Integer),
            Field::new("name", FieldType::Text),
            Field::new("day", FieldType::Date),
            Field::new("at", FieldType::DateTime),
        ];
        let mut ds = Dataset::new("t", GeometryType::None, fields);
        for (n, name) in [(2.5, "a"), (1e300, "b"), (-1.5, "c"), (4.0, "d")] {
            let at = Value::parse("2026-11-23T10:30:00", FieldType::DateTime);
            ds.push(None, vec![Value::Float(n), Value::Int(0), Value::Text(name.into()), Value::Null, at]);
        }
        let (n, whole, day) = (0, 1, 3);
        let preview = |e: &str, field: usize, rows: &[usize]| -> Vec<(usize, Value, Option<PreviewLoss>)> {
            let previewed = preview_calculation(e, &ds, field, rows, None).unwrap_or_else(|e| panic!("{e}"));
            previewed.into_iter().map(|p| (p.row, p.value, p.lost)).collect()
        };
        // The rows asked for, in their order; a clean result loses nothing.
        assert_eq!(preview("n * 2", n, &[0, 3]), vec![(0, Value::Float(5.0), None), (3, Value::Float(8.0), None)]);
        // As the field holds it: a fraction into whole numbers, a number past their range.
        assert_eq!(
            preview("n", whole, &[0, 2]),
            vec![(0, Value::Int(2), Some(PreviewLoss::Fraction)), (2, Value::Int(-1), Some(PreviewLoss::Fraction))]
        );
        assert_eq!(preview("n", whole, &[1]), vec![(1, Value::Null, Some(PreviewLoss::Range))]);
        // Text that isn't a number, an expression's error, a date-time into a date.
        assert_eq!(preview("name", whole, &[0]), vec![(0, Value::Null, Some(PreviewLoss::Unheld))]);
        assert_eq!(preview("n / 0", n, &[0]), vec![(0, Value::Null, Some(PreviewLoss::Error(rustgis_data::query::Fault::DivisionByZero)))]);
        let at = preview("at", day, &[0]);
        assert_eq!((at[0].0, at[0].2), (0, Some(PreviewLoss::Time)));
        assert!(matches!(at[0].1, Value::Date(_)), "{:?}", at[0].1);
        // A null asked for loses nothing.
        assert_eq!(preview("null", n, &[0]), vec![(0, Value::Null, None)]);
        // No rows, or rows past the end: nothing previewed.
        assert_eq!(preview("n", n, &[]), vec![]);
        assert_eq!(preview("n", n, &[3, 4, 99]), vec![(3, Value::Float(4.0), None)]);
        // An expression that doesn't read: the check's error.
        assert_eq!(preview_calculation("nosuch * 2", &ds, n, &[0], None), Err(check_calculation("nosuch * 2", &ds).unwrap_err()));
        assert!(preview_calculation("n", &ds, 9, &[0], None).is_err(), "no such field");
    }

    /// The run's notices still count each loss as before the preview shared their reading: a
    /// fraction, a value not read, an error, once each.
    #[test]
    fn calculate_field_notices_count_what_the_preview_reads() {
        let mut ds = Dataset::new("t", GeometryType::None, vec![Field::new("n", FieldType::Double), Field::new("name", FieldType::Text)]);
        for (n, name) in [(2.5, "a"), (0.0, "b"), (3.0, "7")] {
            ds.push(None, vec![Value::Float(n), Value::Text(name.into())]);
        }
        let mut losses = WriteLosses::default();
        let calc = Calculation::parse("if(n = 0, 1 / n, n)", &ds).unwrap();
        let written: Vec<Value> = (0..3).map(|r| losses.write(r, calc.eval_or_fault(&ds, r), FieldType::Integer)).collect();
        assert_eq!(written, vec![Value::Int(2), Value::Null, Value::Int(3)]);
        let calc = Calculation::parse("name", &ds).unwrap();
        assert_eq!(losses.write(0, calc.eval_or_fault(&ds, 0), FieldType::Integer), Value::Null);
        let notices: Vec<String> =
            losses.notices(NoticeText::term("Calculate Field"), "n", FieldType::Integer).into_iter().map(|(_, t)| t.english()).collect();
        assert_eq!(notices.len(), 3, "{notices:?}");
        assert!(notices[0].contains("1 result lost its fraction"), "{notices:?}");
        assert!(notices[1].contains("is null in 1 row, whose result isn't"), "{notices:?}");
        assert!(notices[2].contains("because of a division by zero (row 2)"), "{notices:?}");
    }

    /// A calculation past the expression language's length limit is refused, however the earlier
    /// calculator would read it: as quoted text, or with a field named like a literal (#2783).
    #[test]
    fn a_calculation_longer_than_the_limit_is_refused() {
        use rustgis_data::query::MAX_LEN;
        let mut ds = Dataset::new("t", GeometryType::None, vec![Field::new("null", FieldType::Integer)]);
        ds.push(None, vec![Value::Int(4)]);
        // Counted in characters, as the language counts them: `é` is two bytes.
        for (prefix, at) in [("", "quoted"), ("null + ", "joined to a field named null")] {
            let expr = |chars: usize| format!("{prefix}'{}'", "é".repeat(chars - prefix.len() - 2));
            assert!(Calculation::parse(&expr(MAX_LEN), &ds).is_ok(), "{at}, at the limit");
            let refused = Calculation::parse(&expr(MAX_LEN + 1), &ds).err();
            assert_eq!(refused.as_deref(), Some("the expression is too long"), "{at}, one past it");
        }
    }
}

#[cfg(test)]
mod point_tests {
    use super::*;

    /// A caller that handles a command error must not keep a point refused by its surface.
    #[test]
    fn coordinate_point_surface_refusal_does_not_append_in_a_shared_call() {
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let mut s = Session::new(crate::Project::default());
        s.run("edit.enable", &json!({"on":true})).unwrap();
        s.run("layer.template", &json!({"template":"points"})).unwrap();
        let id = s.active_layer.unwrap();
        s.run("edit.addPoint", &json!({"x":1,"y":1})).unwrap();
        let kept = s.map().layer(id).unwrap().dataset.clone();
        let selection = s.map().layer(id).unwrap().selection.clone();
        let counts = s.edit_counts.clone();
        let raster = Raster::new(
            "south",
            1,
            1,
            vec![vec![12.0]],
            GeoTransform { origin_x: -1.0, origin_y: 1.0, pixel_width: 2.0, pixel_height: -2.0 },
            Crs::Epsg(3031),
            None,
            ColorHint::Gray,
            "Float32",
        )
        .unwrap();
        s.map_mut().add_raster("south", rustgis_map::RasterLayer::from_path(raster, "south.tif"));
        s.map_mut().editing.settings.elevation = rustgis_map::design::Elevation::Surface("south".into());
        s.active_layer = Some(id);
        let error = add_point(&mut s, &json!({"x":0,"y":90})).unwrap_err();
        assert!(error.contains("surface"), "{error}");
        assert_eq!(s.map().layer(id).unwrap().dataset, kept, "a caught refusal must not retain the appended row");
        assert_eq!(s.map().layer(id).unwrap().selection, selection);
        assert_eq!(s.edit_counts, counts);
        s.map_mut().editing.settings.elevation = rustgis_map::design::Elevation::Constant(5.0);
        s.map_mut().layer_mut(id).unwrap().design.rules.push(rustgis_map::design::AttributeRule {
            name: "Reject".into(),
            kind: rustgis_map::design::RuleKind::Constraint,
            field: String::new(),
            expression: "1 = 0".into(),
        });
        assert!(add_point(&mut s, &json!({"x":2,"y":2})).unwrap_err().contains("Reject"));
        assert_eq!(s.map().layer(id).unwrap().dataset, kept, "a late refusal also removes the added z column from older rows");
        assert_eq!(s.map().layer(id).unwrap().selection, selection);
        assert_eq!(s.edit_counts, counts);
    }

    #[test]
    fn coordinate_points_share_a_layer_and_undo_as_single_edits() {
        let mut s = Session::new(crate::Project::default());
        s.run("edit.enable", &json!({"on":true})).unwrap();
        let mark = s.notice_mark();
        let first = s.run("edit.addPoint", &json!({"x":14.3,"y":-41.2,"name":"Survey"})).unwrap();
        let id = first["layer"].as_u64().unwrap() as u32;
        let l = s.map().layer(id).unwrap();
        assert_eq!(l.dataset.features.len(), 1);
        assert_eq!(l.dataset.value(0, 0), &Value::Text("Survey".into()));
        assert_eq!(l.dataset.features.geometry(0).as_deref(), Some(&Geometry::Point(rustgis_geom::Coord::new(14.3, -41.2))));
        assert!(s.map().editing.settings.enabled);
        assert_eq!(
            s.notices_since(mark).iter().filter(|n| n.text == "Created a Points layer because no loaded point layer was selected").count(),
            1
        );
        s.run("edit.addPoint", &json!({"x":0,"y":0})).unwrap();
        assert_eq!(s.map().layers.len(), 1);
        assert_eq!(s.map().layer(id).unwrap().dataset.features.len(), 2);
        assert_eq!(
            s.notices_since(mark).iter().filter(|n| n.text == "Created a Points layer because no loaded point layer was selected").count(),
            1
        );
        s.run("edit.undo", &json!({})).unwrap();
        assert_eq!(s.map().layer(id).unwrap().dataset.features.len(), 1);
        s.run("edit.undo", &json!({})).unwrap();
        assert!(s.map().layers.is_empty());
        s.run("edit.redo", &json!({})).unwrap();
        assert_eq!(s.map().layer(id).unwrap().dataset.features.len(), 1);
    }

    #[test]
    fn coordinate_point_refusals_leave_no_layer_and_projected_input_is_converted() {
        let mut s = Session::new(crate::Project::default());
        s.run("edit.enable", &json!({"on":true})).unwrap();
        for p in [
            json!({"x":"bad","y":0}),
            json!({"x":0,"y":91}),
            json!({"x":0,"y":0,"crs":"EPSG:0"}),
            json!({"x":0,"y":0,"name":1}),
            json!({"x":0,"y":0,"layer":true}),
        ] {
            assert!(s.run("edit.addPoint", &p).is_err(), "{p}");
            assert!(s.map().layers.is_empty());
        }
        let at = rustgis_geom::lonlat_to_merc(rustgis_geom::Coord::new(7.44, 46.95));
        s.run("edit.addPoint", &json!({"x":at.x,"y":at.y,"crs":"EPSG:3857"})).unwrap();
        let l = s.map().layers.first().unwrap();
        let Some(shape) = l.dataset.features.geometry(0) else { panic!("point expected") };
        let Geometry::Point(at) = &*shape else { panic!("point expected") };
        assert!((at.x - 7.44).abs() < 1e-8);
        assert!((at.y - 46.95).abs() < 1e-8);
    }

    #[test]
    fn coordinate_points_respect_editing_and_declare_the_surface_for_a_new_layer() {
        use super::super::InputSource;
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let mut s = Session::new(crate::Project::default());
        s.run("edit.enable", &json!({"on":false})).unwrap();
        assert!(s.run("edit.addPoint", &json!({"x":0,"y":0})).unwrap_err().contains("editing is turned off"));
        assert!(s.map().layers.is_empty());
        let raster = Raster::new(
            "dem",
            1,
            1,
            vec![vec![12.0]],
            GeoTransform { origin_x: -1.0, origin_y: 1.0, pixel_width: 2.0, pixel_height: -2.0 },
            Crs::LonLat,
            None,
            ColorHint::Gray,
            "Float32",
        )
        .unwrap();
        let surface = s.map_mut().add_raster("dem", rustgis_map::RasterLayer::from_path(raster, "dem.tif"));
        s.map_mut().editing.settings.elevation = rustgis_map::design::Elevation::Surface("dem".into());
        s.active_layer = None;
        let inputs = point_inputs(&s.input_context(), &json!({"x":0,"y":0})).unwrap();
        assert_eq!(inputs.layers, vec![(s.map().instance_id(), surface)]);
        assert!(inputs.uses_default);
        for crs in ["map", "dem"] {
            let combined = point_inputs(&s.input_context(), &json!({"x":0,"y":0,"crs":crs})).unwrap();
            assert_eq!(
                combined.state.pointer("/feature/surface"),
                Some(&json!("dem")),
                "coordinate inputs retain the feature surface binding: {crs}"
            );
        }
        s.run("edit.enable", &json!({"on":true})).unwrap();
        s.run("edit.addPoint", &json!({"x":0,"y":0})).unwrap();
        let id = s.active_layer.unwrap();
        let held = s.map().layer(id).unwrap().dataset.clone();
        s.run("edit.enable", &json!({"on":false})).unwrap();
        assert!(s.run("edit.addPoint", &json!({"x":1,"y":1})).unwrap_err().contains("editing is turned off"));
        assert_eq!(s.map().layer(id).unwrap().dataset, held);
    }

    #[test]
    fn coordinate_points_inherit_project_storage_and_reopen() {
        use rustgis_data::raster::Crs;
        let mut s = Session::new(crate::Project::default());
        s.run("project.coordinateSystem", &json!({"crs":"EPSG:3857"})).unwrap();
        s.run("edit.addPoint", &json!({"x":14.3,"y":-41.2,"name":"Survey"})).unwrap();
        let expected = Geometry::Point(rustgis_geom::lonlat_to_merc(rustgis_geom::Coord::new(14.3, -41.2)));
        let layer = s.map().layers.first().unwrap();
        assert_eq!(layer.dataset.coord_crs(), Crs::WebMercator);
        assert_eq!(layer.dataset.features.geometry(0).as_deref(), Some(&expected));
        let (text, _) = s.project.saved_text(None).unwrap();
        let reopened = crate::Project::from_json(&text).unwrap();
        let layer = reopened.maps.first().unwrap().layers.first().unwrap();
        assert_eq!(layer.dataset.coord_crs(), Crs::WebMercator);
        assert_eq!(layer.dataset.features.geometry(0).as_deref(), Some(&expected));
        assert_eq!(layer.dataset.value(0, 0), &Value::Text("Survey".into()));
    }

    #[test]
    fn convert_field_clears_numeric_layer_references_with_notice() {
        let mut s = Session::new(crate::Project::default());
        let mut ds = Dataset::new(
            "Sites",
            GeometryType::Point,
            vec![Field::new("when", FieldType::Text), Field::new("unused_date", FieldType::Text)],
        );
        ds.push(
            Some(Geometry::Point(rustgis_geom::Coord::new(0.0, 0.0))),
            vec![Value::Text("2025-01-15".into()), Value::Text("2025-01-16".into())],
        );
        let id = s.map_mut().add_dataset(ds);
        let l = s.map_mut().layer_mut(id).unwrap();
        l.renderer = rustgis_map::Renderer::unique(&l.dataset, &[], "when", Default::default(), l.renderer.base_symbol()).unwrap();
        l.size_by = Some(rustgis_map::symbol_by::SizeBy {
            field: "when".into(),
            min: 0.0,
            max: 10.0,
            min_size: 4.0,
            max_size: 16.0,
            scaling: Default::default(),
            legend_values: Vec::new(),
        });
        l.marker_rotation = Some(rustgis_map::MarkerRotation { field: "when".into(), counterclockwise: false });

        // Clean conversion of a field no layer setting reads must emit no loss notice.
        let clean_mark = s.notice_mark();
        s.run("edit.convertField", &json!({"layer": id, "field": "unused_date", "type": "date"})).unwrap();
        assert!(s.notices_since(clean_mark).is_empty(), "{:?}", s.notices_since(clean_mark));

        // Lossy conversion resets Unique renderer, size_by and marker_rotation with ChangedRepaired.
        let mark = s.notice_mark();
        s.run("edit.convertField", &json!({"layer": id, "field": "when", "type": "date"})).unwrap();
        let l = s.map().layer(id).unwrap();
        assert!(matches!(l.renderer, rustgis_map::Renderer::Single(_)), "Unique renderer on converted field must reset");
        assert!(l.size_by.is_none(), "size_by on converted field must be cleared");
        assert!(l.marker_rotation.is_none(), "marker_rotation on converted field must be cleared");
        let notices = s.notices_since(mark);
        assert!(notices.iter().all(|n| n.loss == Some(LossCode::ChangedRepaired)), "{notices:?}");
        assert!(notices.iter().any(|n| n.text.contains("its symbology used 'when'")), "{notices:?}");
        assert!(notices.iter().any(|n| n.text.contains("sized by 'when'")), "{notices:?}");
        assert!(notices.iter().any(|n| n.text.contains("turned by 'when'")), "{notices:?}");
    }

    #[test]
    fn convert_field_resets_unique_expression_and_updates_scaled_diagram_off_frame() {
        // 1. Unique renderer keyed by an expression referencing the converted field resets,
        // while an expression referencing an unrelated field stays intact.
        let mut s = Session::new(crate::Project::default());
        let mut ds = Dataset::new(
            "Events",
            GeometryType::Point,
            vec![Field::new("when", FieldType::Text), Field::new("other", FieldType::Text), Field::new("amount", FieldType::Double)],
        );
        ds.push(
            Some(Geometry::Point(rustgis_geom::Coord::new(0.0, 0.0))),
            vec![Value::Text("2025-01-15".into()), Value::Text("2025-02-01".into()), Value::Float(10.0)],
        );
        ds.push(
            Some(Geometry::Point(rustgis_geom::Coord::new(1.0, 1.0))),
            vec![Value::Text("2025-01-16".into()), Value::Text("2025-02-02".into()), Value::Float(40.0)],
        );
        let id = s.map_mut().add_dataset(ds);
        let l = s.map_mut().layer_mut(id).unwrap();
        l.renderer = rustgis_map::Renderer::unique_by(&l.dataset, &[], "\"when\"", Default::default(), l.renderer.base_symbol()).unwrap();

        // Converting an unrelated field keeps the expression-based Unique renderer and stays quiet.
        let clean_mark = s.notice_mark();
        s.run("edit.convertField", &json!({"layer": id, "field": "other", "type": "date"})).unwrap();
        assert!(matches!(s.map().layer(id).unwrap().renderer, rustgis_map::Renderer::Unique { expression: Some(_), .. }));
        assert!(s.notices_since(clean_mark).is_empty(), "{:?}", s.notices_since(clean_mark));

        // Attach a scaled diagram combining "when" and "amount", then convert via background worker.
        let l = s.map_mut().layer_mut(id).unwrap();
        l.diagram = Some(rustgis_map::DiagramSettings {
            kind: rustgis_map::DiagramKind::Pie,
            categories: vec![
                rustgis_map::DiagramCategory { field: "when".into(), colour: rustgis_map::Rgba::rgb(200, 50, 50) },
                rustgis_map::DiagramCategory { field: "amount".into(), colour: rustgis_map::Rgba::rgb(50, 50, 200) },
            ],
            size: rustgis_map::DiagramSize::Scaled { min_size: 8.0, max_size: 24.0, min: 0.0, max: 100.0 },
            start_angle: 0.0,
            background: None,
            stroke: rustgis_map::DiagramSettings::default_stroke(),
            stroke_width: rustgis_map::DiagramSettings::default_stroke_width(),
            labels: rustgis_map::DiagramLabel::None,
        });

        let params = json!({"layer": id, "field": "when", "type": "date"});
        let ahead = crate::cmd::reads::read_ahead(&mut s, "edit.convertField", &params).unwrap();
        assert!(ahead.reads(), "layer edit.convertField must prepare work off the UI thread");
        let control = std::sync::Arc::new(rustgis_analysis::control::Control::new());
        let read = ahead.run(&control).unwrap();
        let mark = s.notice_mark();
        s.finish_read(read).unwrap();

        let l = s.map().layer(id).unwrap();
        assert!(matches!(l.renderer, rustgis_map::Renderer::Single(_)), "expression-based Unique renderer must reset");
        let dg = l.diagram.as_ref().expect("remaining diagram category must survive");
        assert_eq!(dg.categories.len(), 1);
        assert_eq!(dg.categories[0].field, "amount");
        assert!(
            matches!(dg.size, rustgis_map::DiagramSize::Scaled { min, max, .. } if (min - 10.0).abs() < 1e-9 && (max - 40.0).abs() < 1e-9),
            "scaled diagram range must be updated from worker result: {:?}",
            dg.size
        );
        let notices = s.notices_since(mark);
        assert!(notices.iter().all(|n| n.loss == Some(LossCode::ChangedRepaired)), "{notices:?}");
        assert!(notices.iter().any(|n| n.text.contains("its symbology used 'when'")), "{notices:?}");
        assert!(notices.iter().any(|n| n.text.contains("its diagram drew 'when'")), "{notices:?}");
    }

    #[test]
    fn field_cleanup_notices_translate_argument_terms() {
        let mut s = Session::new(crate::Project::default());
        let mut ds =
            Dataset::new("Events", GeometryType::Point, vec![Field::new("when", FieldType::Text), Field::new("dropme", FieldType::Double)]);
        ds.push(Some(Geometry::Point(rustgis_geom::Coord::new(0.0, 0.0))), vec![Value::Text("2024-05-01".into()), Value::Float(10.0)]);
        let id = s.map_mut().add_dataset(ds);
        {
            let l = s.map_mut().layer_mut(id).unwrap();
            l.extrusion = Some(rustgis_map::effects::Extrusion {
                field: Some("when".into()),
                base_field: Some("when".into()),
                ..rustgis_map::effects::Extrusion::default()
            });
            l.symbol_by.size = Some("\"when\"".into());
            l.symbol_by.fill = Some("CASE WHEN \"when\" > 0 THEN '#ff0000' ELSE '#0000ff' END".into());
            l.labels.default.by.size = Some("\"when\"".into());
            l.labels.default.by.angle = Some("\"when\"".into());
        }
        let mark = s.notice_mark();
        s.run("edit.convertField", &json!({"layer": id, "field": "when", "type": "date"})).unwrap();
        let tr = |key: &str, args: &[(&str, &str)]| -> String {
            let mut out = match key {
                "height" => "HOEHE".to_string(),
                "base" => "BASIS".to_string(),
                "size" => "GROESSE".to_string(),
                "fill colour" => "FUELLFARBE".to_string(),
                "angle" => "WINKEL".to_string(),
                "colour" => "FARBE".to_string(),
                "outline colour" => "UMRISSFARBE".to_string(),
                "outline width" => "UMRISSBREITE".to_string(),
                "priority" => "PRIORITAET".to_string(),
                other => other.to_string(),
            };
            for (k, v) in args {
                out = out.replace(&format!("{{{k}}}"), v);
            }
            out
        };
        let translated: Vec<String> = s.notices_since(mark).iter().filter_map(|n| n.translated(tr)).collect();
        assert!(translated.iter().any(|t| t.contains("HOEHE and BASIS")), "{translated:?}");
        assert!(translated.iter().any(|t| t.contains("GROESSE and FUELLFARBE")), "{translated:?}");
        assert!(translated.iter().any(|t| t.contains("Default's GROESSE and WINKEL")), "{translated:?}");

        {
            let l = s.map_mut().layer_mut(id).unwrap();
            l.extrusion = Some(rustgis_map::effects::Extrusion {
                field: Some("dropme".into()),
                base_field: Some("dropme".into()),
                ..rustgis_map::effects::Extrusion::default()
            });
            l.symbol_by.stroke = Some("CASE WHEN \"dropme\" > 0 THEN '#ff0000' ELSE '#0000ff' END".into());
            l.symbol_by.stroke_width = Some("\"dropme\"".into());
            l.labels.default.by.color = Some("CASE WHEN \"dropme\" > 0 THEN '#ff0000' ELSE '#0000ff' END".into());
            l.labels.default.priority = Some("\"dropme\"".into());
        }
        let del_mark = s.notice_mark();
        s.run("edit.deleteField", &json!({"layer": id, "field": "dropme"})).unwrap();
        let del_translated: Vec<String> = s.notices_since(del_mark).iter().filter_map(|n| n.translated(tr)).collect();
        assert!(del_translated.iter().any(|t| t.contains("HOEHE and BASIS")), "{del_translated:?}");
        assert!(del_translated.iter().any(|t| t.contains("UMRISSFARBE and UMRISSBREITE")), "{del_translated:?}");
        assert!(del_translated.iter().any(|t| t.contains("Default's FARBE")), "{del_translated:?}");
        assert!(del_translated.iter().any(|t| t.contains("Default's PRIORITAET")), "{del_translated:?}");

        // Regression test: deleting a field referenced by >5 label classes caps the list via
        // NoticeText::list_capped so recursion depth stays bounded.
        s.run("edit.addField", &json!({"layer": id, "name": "many", "type": "double"})).unwrap();
        {
            let l = s.map_mut().layer_mut(id).unwrap();
            l.labels.classes.clear();
            for i in 0..8 {
                let mut cls = l.labels.default.clone();
                cls.name = format!("Class{i}");
                cls.where_ = Some(format!("\"many\" > {i}"));
                cls.by.size = Some("\"many\"".into());
                l.labels.classes.push(cls);
            }
        }
        let many_mark = s.notice_mark();
        s.run("edit.deleteField", &json!({"layer": id, "field": "many"})).unwrap();
        let many_notices: Vec<String> = s.notices_since(many_mark).iter().map(|n| n.text.clone()).collect();
        assert!(many_notices.iter().any(|t| t.contains("3 more")), "expected capped class list: {many_notices:?}");
    }

    /// Add Field then Calculate Field over a whole layer, and Calculate Field writing other text over
    /// a read text field, keep the column as a read one is kept (#3902), not as a value per cell:
    /// the layer holds no more than the same rows read afresh.
    #[test]
    fn a_calculated_column_is_kept_as_a_read_one_is() {
        let n = 3 * 4096;
        let fields = vec![Field::new("name", FieldType::Text), Field::new("n", FieldType::Integer)];
        let mut ds = Dataset::new("w", rustgis_data::GeometryType::Point, fields);
        ds.features = rustgis_data::Features::from(
            (0..n)
                .map(|i| {
                    let geometry = Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(i as f64, 0.0)));
                    rustgis_data::Feature::new(i as u64 + 1, geometry, vec![Value::Text(format!("parcel {i:06}")), Value::Int(i as i64)])
                })
                .collect::<Vec<_>>(),
        );
        let mut s = Session::new(crate::Project::default());
        crate::cmd::layer::add_dataset(&mut s, ds);
        s.map_mut().editing.settings.enabled = true;
        s.run("edit.addField", &json!({"layer": "w", "name": "half", "type": "double"})).unwrap();
        s.run("edit.calculateField", &json!({"layer": "w", "field": "half", "expression": "n / 2.0"})).unwrap();
        s.run("edit.calculateField", &json!({"layer": "w", "field": "name", "expression": "upper(name)"})).unwrap();
        let features = &s.map().layers[0].dataset.features;
        assert_eq!(features.value(5, 0).to_value(), Value::Text("PARCEL 000005".into()));
        assert_eq!(features.value(5, 2).to_value(), Value::Float(2.5));
        let read = rustgis_data::Features::from(features.to_rows());
        assert!(features.held_bytes() <= read.held_bytes(), "{} > {}", features.held_bytes(), read.held_bytes());
    }

    #[test]
    fn delete_field_removes_relationships_using_it_and_notifies_with_loss_code() {
        let mut s = Session::new(crate::Project::default());
        let countries_csv = "lon,lat,name,region\n-47.9,-15.8,Brazil,South America\n-58.4,-34.6,Argentina,South America\n";
        let cities_csv = "\
lon,lat,city,adm0name,region,spare
-46.6,-23.5,Sao Paulo,Brazil,South America,a
-43.2,-22.9,Rio de Janeiro,Brazil,South America,b
-47.9,-15.8,Brasilia,Brazil,South America,c
-58.4,-34.6,Buenos Aires,Argentina,South America,d
";
        s.run("layer.addDataText", &json!({"fileName": "Countries.csv", "text": countries_csv, "name": "Countries"})).unwrap();
        s.run("layer.addDataText", &json!({"fileName": "Cities.csv", "text": cities_csv, "name": "Cities"})).unwrap();

        // The issue's script: relate Countries -> Cities, select Brazil, verify related finds 3 cities.
        s.run(
            "data.relate",
            &json!({"name": "Country of city", "origin": "Countries", "originKey": "name", "destination": "Cities", "destinationKey": "adm0name"}),
        )
        .unwrap();
        s.run("select.byAttributes", &json!({"layer": "Countries", "where": "name = 'Brazil'"})).unwrap();
        let before = s.run("data.related", &json!({"select": false})).unwrap();
        assert_eq!(before["related"], 3);

        // No relationship used `spare`: deleting it emits no DroppedReference notice and keeps the relationship.
        let mark = s.notice_mark();
        s.run("edit.deleteField", &json!({"layer": "Cities", "field": "spare"})).unwrap();
        let ref_notices: Vec<_> = s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedReference)).collect();
        assert!(ref_notices.is_empty(), "unrelated field should not emit DroppedReference: {ref_notices:?}");
        assert_eq!(s.map().editing.relationships.len(), 1);

        // A refused deletion (definition query reads the key) keeps the relationship and emits no notice.
        s.run("layer.definitionQuery", &json!({"layer": "Cities", "where": "adm0name = 'Brazil'"})).unwrap();
        let mark = s.notice_mark();
        assert!(s.run("edit.deleteField", &json!({"layer": "Cities", "field": "adm0name"})).is_err());
        assert_eq!(s.map().editing.relationships.len(), 1);
        assert!(s.notices_since(mark).iter().all(|n| n.loss() != Some(LossCode::DroppedReference)));
        s.run("layer.definitionQuery", &json!({"layer": "Cities", "where": ""})).unwrap();

        // Deleting the destination key field removes the relationship and emits one DroppedReference notice.
        let mark = s.notice_mark();
        s.run("edit.deleteField", &json!({"layer": "Cities", "field": "adm0name"})).unwrap();
        assert!(s.map().editing.relationships.is_empty());
        let err = s.run("data.related", &json!({"select": false})).unwrap_err();
        assert_eq!(err, "the map has no relationships");
        let ref_notices: Vec<_> = s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedReference)).collect();
        assert_eq!(ref_notices.len(), 1, "{:?}", s.notices_since(mark));
        assert_eq!(
            ref_notices[0].text,
            "Country of city (Countries – Cities): it used the deleted field adm0name as a key, so it is removed"
        );
        let tr = |key: &str, args: &[(&str, &str)]| {
            let mut out = key.replace("as a key", "ALS SCHLUESSEL");
            for (k, v) in args {
                out = out.replace(&format!("{{{k}}}"), v);
            }
            out
        };
        assert!(
            ref_notices[0]
                .translated(tr)
                .is_some_and(|t| t.contains("Country of city (Countries – Cities)") && t.contains("ALS SCHLUESSEL")),
            "notice should be translatable"
        );

        // One Undo restores both the field and the relationship.
        s.run("edit.undo", &json!({})).unwrap();
        assert!(s.map().layer_by_name("Cities").unwrap().dataset.field_index("adm0name").is_some());
        assert_eq!(s.map().editing.relationships.len(), 1);
        let after_undo = s.run("data.related", &json!({"select": false})).unwrap();
        assert_eq!(after_undo["related"], 3);

        // Key at the origin end is removed the same way, and one Undo restores it too.
        let mark = s.notice_mark();
        s.run("edit.deleteField", &json!({"layer": "Countries", "field": "name"})).unwrap();
        assert!(s.map().editing.relationships.is_empty());
        assert_eq!(s.run("data.related", &json!({"select": false})).unwrap_err(), "the map has no relationships");
        let ref_notices: Vec<_> = s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedReference)).collect();
        assert_eq!(ref_notices.len(), 1, "{:?}", s.notices_since(mark));
        assert_eq!(ref_notices[0].text, "Country of city (Countries – Cities): it used the deleted field name as a key, so it is removed");
        s.run("edit.undo", &json!({})).unwrap();
        assert!(s.map().layer_by_name("Countries").unwrap().dataset.field_index("name").is_some());
        assert_eq!(s.run("data.related", &json!({"select": false})).unwrap()["related"], 3);
    }

    #[test]
    fn delete_field_keeps_unrelated_and_same_named_layer_relationships_and_handles_case_twins() {
        let mut s = Session::new(crate::Project::default());
        let countries_csv = "lon,lat,name,region\n-47.9,-15.8,Brazil,South America\n";
        let cities_csv = "lon,lat,city,adm0name,region\n-46.6,-23.5,Sao Paulo,Brazil,South America\n";
        s.run("layer.addDataText", &json!({"fileName": "Countries.csv", "text": countries_csv, "name": "Countries"})).unwrap();
        s.run("layer.addDataText", &json!({"fileName": "Cities1.csv", "text": cities_csv, "name": "Cities"})).unwrap();
        s.run("layer.addDataText", &json!({"fileName": "Cities2.csv", "text": cities_csv, "name": "CitiesOther"})).unwrap();
        s.run("layer.rename", &json!({"layer": "CitiesOther", "name": "Cities"})).unwrap();

        let city_ids: Vec<u32> = s.map().layers.iter().filter(|l| l.name == "Cities").map(|l| l.id).collect();
        assert_eq!(city_ids.len(), 2);
        let (first_cities, second_cities) = (city_ids[0], city_ids[1]);
        assert_eq!(s.map().layer_by_name("Cities").unwrap().id, first_cities);

        s.run(
            "data.relate",
            &json!({"name": "Country of city", "origin": "Countries", "originKey": "name", "destination": "Cities", "destinationKey": "adm0name"}),
        )
        .unwrap();
        s.run(
            "data.relate",
            &json!({"name": "Region of city", "origin": "Countries", "originKey": "region", "destination": "Cities", "destinationKey": "region"}),
        )
        .unwrap();

        // Deleting `adm0name` from the second "Cities" layer (which the relationship does not resolve to)
        // leaves both relationships intact and emits no DroppedReference notice.
        let mark = s.notice_mark();
        s.run("edit.deleteField", &json!({"layer": second_cities, "field": "adm0name"})).unwrap();
        assert_eq!(s.map().editing.relationships.len(), 2);
        assert!(s.notices_since(mark).iter().all(|n| n.loss() != Some(LossCode::DroppedReference)));

        // Deleting `adm0name` from the first "Cities" layer removes only "Country of city";
        // "Region of city" (on another field of the same layer) stays.
        let mark = s.notice_mark();
        s.run("edit.deleteField", &json!({"layer": first_cities, "field": "adm0name"})).unwrap();
        let remaining: Vec<&str> = s.map().editing.relationships.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(remaining, ["Region of city"]);
        let ref_notices: Vec<_> = s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedReference)).collect();
        assert_eq!(ref_notices.len(), 1);
        assert_eq!(
            ref_notices[0].text,
            "Country of city (Countries – Cities): it used the deleted field adm0name as a key, so it is removed"
        );
        s.run("select.byAttributes", &json!({"layer": "Countries", "where": "name = 'Brazil'"})).unwrap();
        assert_eq!(s.run("data.related", &json!({"select": false})).unwrap()["related"], 1);

        // Case twins: key written as "ADM0NAME" resolves to `adm0name` (first field) while `Adm0Name` also exists.
        let twins_csv = "lon,lat,adm0name,Adm0Name\n-46.6,-23.5,Brazil,Argentina\n";
        s.run("layer.addDataText", &json!({"fileName": "Twins.csv", "text": twins_csv, "name": "Twins"})).unwrap();
        s.map_mut().editing.relationships.clear();
        s.map_mut().editing.relationships.push(rustgis_map::design::Relationship {
            name: "Twin link".into(),
            origin: "Countries".into(),
            origin_key: "name".into(),
            destination: "Twins".into(),
            destination_key: "ADM0NAME".into(),
        });
        assert_eq!(s.run("data.related", &json!({"select": false})).unwrap()["related"], 1);

        // Deleting the second twin (`Adm0Name`, not the one `ADM0NAME` resolves to) keeps the relationship.
        let mark = s.notice_mark();
        s.run("edit.deleteField", &json!({"layer": "Twins", "field": "Adm0Name"})).unwrap();
        assert_eq!(s.map().editing.relationships.len(), 1);
        assert!(s.notices_since(mark).iter().all(|n| n.loss() != Some(LossCode::DroppedReference)));
        s.run("edit.undo", &json!({})).unwrap();

        // Deleting the resolved field (`adm0name`) removes the relationship; it does NOT switch to `Adm0Name`.
        let mark = s.notice_mark();
        s.run("edit.deleteField", &json!({"layer": "Twins", "field": "adm0name"})).unwrap();
        assert!(s.map().editing.relationships.is_empty());
        assert_eq!(s.run("data.related", &json!({"select": false})).unwrap_err(), "the map has no relationships");
        let ref_notices: Vec<_> = s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedReference)).collect();
        assert_eq!(ref_notices.len(), 1);
        assert_eq!(ref_notices[0].text, "Twin link (Countries – Twins): it used the deleted field adm0name as a key, so it is removed");
    }

    #[test]
    fn delete_field_combines_multiple_removed_relationships_into_one_notice() {
        let mut s = Session::new(crate::Project::default());
        let countries_csv = "lon,lat,name\n-47.9,-15.8,Brazil\n";
        let cities_csv = "lon,lat,adm0name\n-46.6,-23.5,Brazil\n";
        let capitals_csv = "lon,lat,country\n-47.9,-15.8,Brazil\n";
        s.run("layer.addDataText", &json!({"fileName": "Countries.csv", "text": countries_csv, "name": "Countries"})).unwrap();
        s.run("layer.addDataText", &json!({"fileName": "Cities.csv", "text": cities_csv, "name": "Cities"})).unwrap();
        s.run("layer.addDataText", &json!({"fileName": "Capitals.csv", "text": capitals_csv, "name": "Capitals"})).unwrap();

        s.run(
            "data.relate",
            &json!({"name": "Country of city", "origin": "Countries", "originKey": "name", "destination": "Cities", "destinationKey": "adm0name"}),
        )
        .unwrap();
        s.run(
            "data.relate",
            &json!({"name": "Capital of country", "origin": "Countries", "originKey": "name", "destination": "Capitals", "destinationKey": "country"}),
        )
        .unwrap();

        let mark = s.notice_mark();
        s.run("edit.deleteField", &json!({"layer": "Countries", "field": "name"})).unwrap();
        assert!(s.map().editing.relationships.is_empty());
        let ref_notices: Vec<_> = s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedReference)).collect();
        assert_eq!(ref_notices.len(), 1);
        assert_eq!(
            ref_notices[0].text,
            "Country of city (Countries – Cities) and Capital of country (Countries – Capitals): they used the deleted field name as a key, so they are removed"
        );

        // Undo and test >5 relationships to ensure the list stays capped for bounded recursion.
        s.run("edit.undo", &json!({})).unwrap();
        for i in 0..5 {
            s.run(
                "data.relate",
                &json!({"name": format!("Link {i}"), "origin": "Countries", "originKey": "name", "destination": "Cities", "destinationKey": "adm0name"}),
            )
            .unwrap();
        }
        assert_eq!(s.map().editing.relationships.len(), 7);
        let mark = s.notice_mark();
        s.run("edit.deleteField", &json!({"layer": "Countries", "field": "name"})).unwrap();
        assert!(s.map().editing.relationships.is_empty());
        let ref_notices: Vec<_> = s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedReference)).collect();
        assert_eq!(ref_notices.len(), 1);
        assert!(ref_notices[0].text.contains("; 2 more"), "expected capped list: {}", ref_notices[0].text);
    }
}
