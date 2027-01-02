// CIM v2/v3 layer, map, symbol and renderer specifications
// (https://github.com/Esri/cim-spec). These exceptions are scoped to the
// owning type. A zero or false on an unfamiliar property is still a loss.
use super::Item;

// CIMNumberFormat.md v2/v3. Only the ordinary decimal presentation
// needs no notice. Keep unknown options and non-numeric formats visible.
pub(super) fn plain_number(format: Item<'_>) -> bool {
    format.kind() == "CIMNumericFormat"
        && format.children().into_iter().all(|(key, v)| match key.to_ascii_lowercase().as_str() {
            "type" => true,
            "alignmentoption" => v.text() == "esriAlignRight",
            "alignmentwidth" => v.num() == Some(0.),
            "roundingoption" => v.text() == "esriRoundNumberOfDecimals",
            "roundingvalue" => v.num() == Some(6.),
            "showplussign" | "useseparator" | "zeropad" => !v.enabled(),
            _ => false,
        })
}

pub(super) fn quiet(owner: Item<'_>, key: &str, value: Item<'_>) -> bool {
    let key = key.to_ascii_lowercase();
    let key = key.as_str();
    let zero = || value.num() == Some(0.);
    let off = || !value.enabled();
    let kind = owner.kind();
    match kind {
        "CIMMap" | "CIMFeatureLayer" | "CIMGroupLayer" | "CIMRasterLayer" => {
            match key {
                // Catalogue, authoring, cache, interaction and 3D state.
                "sourcemodifiedtime"
                | "metadatauri"
                | "usesourcemetadata"
                | "description"
                | "sourceuri"
                | "attribution"
                | "expanded"
                | "showlegends"
                | "displaycachetype"
                | "maxdisplaycacheage"
                | "servicelayerid"
                | "searchable"
                | "showmaptips"
                | "showpopups"
                | "htmlpopupenabled"
                | "autogeneratefeaturetemplates"
                | "featuretemplates"
                | "featurecachetype"
                | "snappable"
                | "layerelevation"
                | "layer3dproperties"
                | "featureelevationexpression"
                | "isflattened"
                | "hotlinkfield"
                | "snappingproperties"
                | "useservicelayerids"
                | "scaledisplayformat"
                | "scalelevels"
                | "enablenavigationbelowground"
                | "nearplaneclipdistancemode"
                | "nearplaneclipdistance"
                | "defaultglobetransparency"
                | "elevationsurfaces"
                | "illumination" => true,
                "layertype" => value.text() == "Operational",
                "minscale" | "maxscale" | "referencescale" | "defaultrotation" | "defaultscale" => zero(),
                "refreshrateunit" => matches!(owner.get("refreshRate").num(), None | Some(-1. | 0.)),
                "selectable" => true,
                "timedisplay" if kind == "CIMMap" && value.kind() == "CIMMapTimeDisplay" => {
                    // CIMMapTimeDisplay may serialize a TimeExtent with just
                    // the Empty flag and neither endpoint. Preserve any other
                    // content as a possible time filter.
                    !value.get("hasLiveData").is_true()
                        && ["currentTimeExtent", "timeValue"].iter().all(|k| {
                            let extent = value.get(k);
                            !extent.present()
                                || (extent.kind() == "TimeExtent"
                                    && extent.children().iter().all(|(key, _)| *key == "type" || key.eq_ignore_ascii_case("empty")))
                        })
                }
                "studyareaspatialrel" => !owner.get("studyArea").present(),
                "selectionsymbol" => !owner.get("useSelectionSymbol").enabled(),
                "displayfilters" => !owner.get("enableDisplayFilters").enabled(),
                "previousobservationscount" => !owner.get("showPreviousObservations").enabled(),
                "labelvisibility"
                | "useselectionsymbol"
                | "enabledisplayfilters"
                | "userealworldsymbolsizes"
                | "showpreviousobservations"
                | "showtracks"
                | "cliptofullextent"
                | "enablewraparound"
                | "simulateoverprint"
                | "includemaximuminscaleranges" => off(),
                "clippingmode" => value.text() == "None",
                "defaultviewingmode" | "maptype" => value.text() == "Map",
                "viewingmode" => value.text() == "2D",
                "colormodel" => value.text() == "RGB",
                "rgbcolorprofile" => matches!(value.text(), "sRGB IEC61966-2-1" | "sRGB IEC61966-2-1 noBPC"),
                "cmykcolorprofile" => owner.get("colorModel").text() == "RGB",
                _ => false,
            }
        }
        "CIMFeatureTable" | "FeatureTable" => match key {
            "studyareaspatialrel" => !owner.get("studyArea").present(),
            "subtypevalue" => !owner.get("useSubtypeValue").enabled(),
            "usesubtypevalue" => off(),
            "editable" | "selectrelateddata" | "displayfield" | "searchorder" | "islicenseddatasource" => true,
            _ => false,
        },
        "CIMFieldDescription" => match key {
            "readonly" | "highlight" | "valueasratio" => off(),
            "searchable" | "searchmode" => true,
            _ => false,
        },
        // Explicit class symbols supply the ink. The ramp seeds new classes.
        "CIMClassBreaksRenderer" | "CIMUniqueValueRenderer" => match key {
            "heading" => owner.kind() == "CIMUniqueValueRenderer" || value.text().trim().is_empty(),
            "colorramp" => value.kind().ends_with("ColorRamp") && (!owner.list("groups").is_empty() || !owner.list("breaks").is_empty()),
            _ => false,
        },
        "CIMSymbolReference" => match key {
            "symbolname" | "stylepath" => true,
            "mindistance" | "maxdistance" => zero(),
            _ => false,
        },
        "CIMSimpleRenderer" | "CIMUniqueValueClass" | "CIMClassBreak" => match key {
            "editable" => true,
            "patch" => value.text() == "Default",
            "description" | "label" => value.text().is_empty(),
            _ => false,
        },
        "CIMPolygonSymbol" | "CIMLineSymbol" | "CIMPointSymbol" => match key {
            "anglealignment" => value.text() == "Display",
            "thumbnailuri" => true,
            "userealworldsymbolsizes" => off(),
            _ => false,
        },
        "CIMSolidFill" | "CIMSolidStroke" | "CIMVectorMarker" | "CIMPictureMarker" | "CIMCharacterMarker" | "CIMHatchFill" => match key {
            "name"
            | "primitivename"
            | "colorlocked"
            | "anchor3d"
            | "height3d"
            | "linestyle3d"
            | "closecaps3d"
            | "anglex"
            | "angley"
            | "dominantsizeaxis3d"
            | "offsetz"
            | "billboardmode3d"
            | "depth3d"
            | "verticalorientation3d" => true,
            "overprint" => off(),
            "rotation" | "offsetx" | "offsety" => zero(),
            "rotateclockwise" => off() || owner.get("rotation").num() == Some(0.),
            "anchorpointunits" => !owner.get("anchorPoint").present(),
            // Map lines and ordinary polygon outlines use round joins.
            "capstyle" | "joinstyle" if kind == "CIMSolidStroke" => value.text() == "Round",
            "miterlimit" => owner.get("joinStyle").text() == "Round",

            _ => false,
        },
        _ => false,
    }
}
