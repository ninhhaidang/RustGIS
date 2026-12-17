"""Generates a corpus of QGIS project (.qgs) and style (.qml) files, each varying one thing, with
the QGIS API (run in the QGIS Flatpak). Output: OUT (argv[1]).

  data/      a GeoPackage (points, lines, polygons with a few fields) and a small GeoTIFF
  qml/       one style per symbol layer type, renderer, paint effect, label setting,
             data-defined property and raster renderer
  qgs/       projects: every provider, project structure (groups, themes, bookmarks, variables,
             relations, joins, virtual fields, time), a layout with every item, map sheets,
             annotations
  types.txt  the element types this QGIS knows (the inventory to cover)
  log.txt    what was written, and what failed
  renders/   QGIS's PNG export of each map sheet, for comparing (not part of the corpus)

The projects are then scrubbed of the user's name and absolute paths (scrub.py).

By Dominik Strebel (@pick2510), for the RustGIS project. Apache-2.0.
"""
import os
import sys
import traceback

from qgis.core import (
    Qgis, QgsApplication, QgsProject, QgsVectorLayer, QgsRasterLayer, QgsField, QgsFeature,
    QgsGeometry, QgsPointXY, QgsVectorFileWriter, QgsCoordinateReferenceSystem, QgsSymbol,
    QgsSingleSymbolRenderer, QgsCategorizedSymbolRenderer, QgsRendererCategory,
    QgsGraduatedSymbolRenderer, QgsRendererRange, QgsRuleBasedRenderer, QgsPalLayerSettings,
    QgsVectorLayerSimpleLabeling, QgsRuleBasedLabeling, QgsTextFormat, QgsTextBufferSettings,
    QgsTextBackgroundSettings, QgsTextShadowSettings, QgsProperty, QgsSymbolLayer,
    QgsReadWriteContext, QgsMapLayerStyle, QgsLayerTreeGroup, QgsMapThemeCollection,
    QgsBookmark, QgsReferencedRectangle, QgsRectangle, QgsExpressionContextUtils, QgsRelation,
    QgsVectorLayerJoinInfo, QgsPrintLayout, QgsLayoutItemMap, QgsLayoutItemLabel,
    QgsLayoutItemLegend, QgsLayoutItemScaleBar, QgsLayoutItemPicture, QgsLayoutItemShape,
    QgsLayoutItemPolygon, QgsLayoutItemPolyline, QgsLayoutItemAttributeTable, QgsLayoutFrame,
    QgsLayoutItemHtml, QgsLayoutItemMarker, QgsLayoutPoint, QgsLayoutSize, QgsUnitTypes, QgsLayoutMeasurement,
    QgsAnnotationLayer, QgsAnnotationPointTextItem, QgsAnnotationMarkerItem,
    QgsAnnotationLineItem, QgsAnnotationPolygonItem, QgsAnnotationPictureItem,
    QgsAnnotationRectangleTextItem, QgsAnnotationLineTextItem, QgsPoint, QgsLineString,
    QgsPolygon, QgsSingleBandPseudoColorRenderer, QgsRasterShader, QgsColorRampShader,
    QgsSingleBandGrayRenderer, QgsMultiBandColorRenderer, QgsPalettedRasterRenderer,
    QgsHillshadeRenderer, QgsRasterContourRenderer, QgsHeatmapRenderer,
    QgsInvertedPolygonRenderer, Qgs25DRenderer, QgsMergedFeatureRenderer,
    QgsPointClusterRenderer, QgsPointDisplacementRenderer, QgsNullSymbolRenderer,
    QgsEmbeddedSymbolRenderer, QgsEffectStack, QgsVectorLayerTemporalProperties,
    QgsDateTimeRange, QgsStyle, QgsGradientColorRamp, QgsLayerTreeLayer,
    QgsDiagramSettings, QgsDiagramLayerSettings, QgsSingleCategoryDiagramRenderer,
    QgsLinearlyInterpolatedDiagramRenderer, QgsPieDiagram, QgsHistogramDiagram,
    QgsStackedBarDiagram, QgsTextDiagram, QgsGroupLayer, QgsPolymorphicRelation,
)
from qgis.PyQt.QtCore import Qt, QVariant, QMetaType, QDateTime, QDate, QTime, QSizeF
from qgis.PyQt.QtGui import QColor, QPainter

OUT = os.path.abspath(sys.argv[1])
LOG = []


def log(msg):
    LOG.append(msg)
    print(msg, flush=True)


def attempt(name, fn):
    try:
        fn()
        log(f"ok      {name}")
    except Exception as e:  # noqa: BLE001 - the corpus keeps going; the log says what failed
        log(f"FAILED  {name}: {type(e).__name__}: {e}")
        LOG.append(traceback.format_exc())


QgsApplication.setPrefixPath("/app", True)
app = QgsApplication([], False)
app.initQgis()
for d in ("data", "qml", "qgs"):
    os.makedirs(os.path.join(OUT, d), exist_ok=True)
CRS = QgsCoordinateReferenceSystem("EPSG:2056")
GPKG = os.path.join(OUT, "data", "sample.gpkg")
TIF = os.path.join(OUT, "data", "dem.tif")


# ---------------------------------------------------------------------------------------------
# Data

def field(name, t):
    return QgsField(name, t)


def make_data():
    if os.path.exists(GPKG):
        os.remove(GPKG)
    specs = {
        "points": ("Point", [(2696500 + i * 150, 1261500 + (i % 3) * 120) for i in range(9)]),
        "lines": ("LineString", None),
        "polygons": ("Polygon", None),
    }
    first = True
    for name, (geom, coords) in specs.items():
        vl = QgsVectorLayer(f"{geom}?crs=EPSG:2056", name, "memory")
        pr = vl.dataProvider()
        pr.addAttributes([
            field("id", QMetaType.Type.Int), field("name", QMetaType.Type.QString),
            field("kind", QMetaType.Type.QString), field("value", QMetaType.Type.Double),
            field("angle", QMetaType.Type.Double), field("day", QMetaType.Type.QDate),
        ])
        vl.updateFields()
        feats = []
        for i in range(9):
            f = QgsFeature(vl.fields())
            x, y = 2696500 + i * 150, 1261500 + (i % 3) * 120
            if geom == "Point":
                g = QgsGeometry.fromPointXY(QgsPointXY(x, y))
            elif geom == "LineString":
                g = QgsGeometry.fromPolylineXY([QgsPointXY(x, y), QgsPointXY(x + 100, y + 80), QgsPointXY(x + 220, y + 40)])
            else:
                g = QgsGeometry.fromPolygonXY([[QgsPointXY(x, y), QgsPointXY(x + 120, y), QgsPointXY(x + 120, y + 90), QgsPointXY(x, y + 90), QgsPointXY(x, y)]])
            f.setGeometry(g)
            f.setAttributes([i, f"Feature {i}", ["a", "b", "c"][i % 3], float(i * 10), float(i * 40), QDate(2024, 1 + i, 1)])
            feats.append(f)
        pr.addFeatures(feats)
        opts = QgsVectorFileWriter.SaveVectorOptions()
        opts.driverName = "GPKG"
        opts.layerName = name
        opts.actionOnExistingFile = QgsVectorFileWriter.ActionOnExistingFile.CreateOrOverwriteFile if first else QgsVectorFileWriter.ActionOnExistingFile.CreateOrOverwriteLayer
        err = QgsVectorFileWriter.writeAsVectorFormatV3(vl, GPKG, QgsProject.instance().transformContext(), opts)
        if err[0] != QgsVectorFileWriter.WriterError.NoError:
            raise RuntimeError(str(err))
        first = False
    from osgeo import gdal, osr
    ds = gdal.GetDriverByName("GTiff").Create(TIF, 40, 30, 3, gdal.GDT_Float32)
    ds.SetGeoTransform((2696400, 25, 0, 1262350, 0, -25))
    srs = osr.SpatialReference()
    srs.ImportFromEPSG(2056)
    ds.SetProjection(srs.ExportToWkt())
    for b in (1, 2, 3):
        band = ds.GetRasterBand(b)
        band.WriteArray(__import__("numpy").fromfunction(lambda r, c: 400 + 3 * r + 2 * c + 10 * b, (30, 40)))
    ds = None


attempt("data", make_data)


def layer(name):
    vl = QgsVectorLayer(f"{GPKG}|layername={name}", name, "ogr")
    if not vl.isValid():
        raise RuntimeError(f"{name} not valid")
    return vl


def raster():
    rl = QgsRasterLayer(TIF, "dem", "gdal")
    if not rl.isValid():
        raise RuntimeError("raster not valid")
    return rl


def save_qml(vl, name):
    path = os.path.join(OUT, "qml", f"{name}.qml")
    msg, ok = vl.saveNamedStyle(path)
    if not ok:
        raise RuntimeError(msg)


# ---------------------------------------------------------------------------------------------
# Symbol layers: one style per type, its defaults, on the geometry it draws

GEOM_OF = {Qgis.SymbolType.Marker: "points", Qgis.SymbolType.Line: "lines", Qgis.SymbolType.Fill: "polygons"}
reg = QgsApplication.symbolLayerRegistry()
for stype, lname in GEOM_OF.items():
    for t in sorted(reg.symbolLayersForType(stype)):
        def one(stype=stype, lname=lname, t=t):
            vl = layer(lname)
            sl = reg.symbolLayerMetadata(t).createSymbolLayer({})
            if sl is None:
                raise RuntimeError("no symbol layer")
            sym = QgsSymbol.defaultSymbol(vl.geometryType())
            sym.changeSymbolLayer(0, sl)
            vl.setRenderer(QgsSingleSymbolRenderer(sym))
            save_qml(vl, f"symbol-{stype.name.lower()}-{t}")
        attempt(f"symbol {stype.name} {t}", one)


# Symbol-level details on a simple symbol: dashes, units, offsets, several layers, levels.
def symbol_details():
    vl = layer("lines")
    sym = QgsSymbol.defaultSymbol(vl.geometryType())
    sl = sym.symbolLayer(0)
    sl.setUseCustomDashPattern(True)
    sl.setCustomDashVector([3.0, 1.5, 0.5, 1.5])
    sl.setWidthUnit(Qgis.RenderUnit.MapUnits)
    sl.setOffset(0.4)
    second = sl.clone()
    second.setUseCustomDashPattern(False)
    second.setColor(QColor("#ffffff"))
    second.setWidth(0.2)
    second.setRenderingPass(1)
    sym.appendSymbolLayer(second)
    sym.setOpacity(0.6)
    vl.setRenderer(QgsSingleSymbolRenderer(sym))
    vl.renderer().setUsingSymbolLevels(True)
    save_qml(vl, "symbol-details-dash-units-offset-levels")


attempt("symbol details", symbol_details)


# Paint effects: each on a simple fill.
for eff in sorted(QgsApplication.paintEffectRegistry().effects()):
    def one(eff=eff):
        vl = layer("polygons")
        sym = QgsSymbol.defaultSymbol(vl.geometryType())
        stack = QgsEffectStack()
        e = QgsApplication.paintEffectRegistry().createEffect(eff)
        stack.appendEffect(e)
        stack.setEnabled(True)
        sym.symbolLayer(0).setPaintEffect(stack)
        vl.setRenderer(QgsSingleSymbolRenderer(sym))
        save_qml(vl, f"effect-{eff}")
    attempt(f"effect {eff}", one)


# Effects as QGIS's Draw Effects dialog makes them, the source drawn after: a drop shadow on the
# renderer (the whole layer's), an outer glow on the symbol layer, each set off its defaults.
def effects_with_source():
    vl = layer("polygons")
    sym = QgsSymbol.defaultSymbol(vl.geometryType())
    shadow = QgsApplication.paintEffectRegistry().createEffect("dropShadow")
    shadow.setOffsetDistance(1.5)
    shadow.setOffsetAngle(90)
    shadow.setOpacity(0.6)
    stack = QgsEffectStack()
    stack.appendEffect(shadow)
    stack.appendEffect(QgsApplication.paintEffectRegistry().createEffect("drawSource"))
    stack.setEnabled(True)
    renderer = QgsSingleSymbolRenderer(sym)
    renderer.setPaintEffect(stack)
    vl.setRenderer(renderer)
    save_qml(vl, "effect-renderer-dropShadow-source")

    vl = layer("polygons")
    sym = QgsSymbol.defaultSymbol(vl.geometryType())
    glow = QgsApplication.paintEffectRegistry().createEffect("outerGlow")
    glow.setColor(QColor(0, 0, 255))
    glow.setSpread(1)
    stack = QgsEffectStack()
    stack.appendEffect(glow)
    stack.appendEffect(QgsApplication.paintEffectRegistry().createEffect("drawSource"))
    stack.setEnabled(True)
    sym.symbolLayer(0).setPaintEffect(stack)
    vl.setRenderer(QgsSingleSymbolRenderer(sym))
    save_qml(vl, "effect-outerGlow-source")


attempt("effects with their source", effects_with_source)


# ---------------------------------------------------------------------------------------------
# Renderers

def renderers():
    out = {}
    pts, polys = layer("points"), layer("polygons")
    ms = QgsSymbol.defaultSymbol(pts.geometryType())
    fs = QgsSymbol.defaultSymbol(polys.geometryType())
    out["singleSymbol"] = ("points", QgsSingleSymbolRenderer(ms.clone()))
    cats = [QgsRendererCategory(v, ms.clone(), v) for v in ("a", "b")] + [QgsRendererCategory(["c", "d"], ms.clone(), "c or d"), QgsRendererCategory("", ms.clone(), "other")]
    out["categorizedSymbol"] = ("points", QgsCategorizedSymbolRenderer("kind", cats))
    out["categorizedSymbol-expression"] = ("points", QgsCategorizedSymbolRenderer("upper(\"kind\")", [QgsRendererCategory("A", ms.clone(), "A")]))
    ranges = [QgsRendererRange(0, 30, ms.clone(), "0-30"), QgsRendererRange(30, 80, ms.clone(), "30-80")]
    g = QgsGraduatedSymbolRenderer("value", ranges)
    out["graduatedSymbol"] = ("points", g)
    g2 = QgsGraduatedSymbolRenderer("value * 2", [QgsRendererRange(0, 100, ms.clone(), "x")])
    g2.setGraduatedMethod(Qgis.GraduatedMethod.Size)
    out["graduatedSymbol-size-expression"] = ("points", g2)
    root = QgsRuleBasedRenderer.Rule(None)
    for label, flt, mn, mx in [("a", "\"kind\" = 'a'", 0, 0), ("big", "\"value\" > 40 AND \"kind\" IN ('b','c')", 1000, 50000), ("fn", "length(\"name\") > 3", 0, 0)]:
        r = QgsRuleBasedRenderer.Rule(ms.clone(), mx, mn, flt, label)
        root.appendChild(r)
    nested = QgsRuleBasedRenderer.Rule(None, 0, 0, "\"value\" < 50", "nested")
    nested.appendChild(QgsRuleBasedRenderer.Rule(ms.clone(), 0, 0, "\"kind\" = 'c'", "inner"))
    root.appendChild(nested)
    else_rule = QgsRuleBasedRenderer.Rule(ms.clone(), 0, 0, "ELSE", "else")
    root.appendChild(else_rule)
    out["RuleRenderer"] = ("points", QgsRuleBasedRenderer(root))
    out["nullSymbol"] = ("points", QgsNullSymbolRenderer())
    out["heatmapRenderer"] = ("points", QgsHeatmapRenderer())
    out["pointCluster"] = ("points", QgsPointClusterRenderer())
    out["pointDisplacement"] = ("points", QgsPointDisplacementRenderer())
    out["invertedPolygonRenderer"] = ("polygons", QgsInvertedPolygonRenderer(QgsSingleSymbolRenderer(fs.clone())))
    out["mergedFeatureRenderer"] = ("polygons", QgsMergedFeatureRenderer(QgsSingleSymbolRenderer(fs.clone())))
    out["25dRenderer"] = ("polygons", Qgs25DRenderer())
    out["embeddedSymbol"] = ("points", QgsEmbeddedSymbolRenderer(ms.clone()))
    return out


def write_renderers():
    for name, (lname, r) in renderers().items():
        def one(name=name, lname=lname, r=r):
            vl = layer(lname)
            vl.setRenderer(r)
            save_qml(vl, f"renderer-{name}")
        attempt(f"renderer {name}", one)


attempt("renderers", write_renderers)


def write_25d():
    """2.5D renderers with their height and angle set, as QGIS's renderer widget sets them: layer
    variables (`qgis_25d_height`, an expression; `qgis_25d_angle`, degrees)."""
    def custom(r):
        r.setRoofColor(QColor(200, 80, 60))
        r.setWallColor(QColor(90, 90, 90))
        r.setShadowEnabled(False)
        r.setWallShadingEnabled(False)

    def shadowed(r):
        r.setShadowColor(QColor(40, 0, 80))
        r.setShadowSpread(9)

    for name, height, angle, setup in [
        ("25dRenderer-height-number", "25", 70, lambda r: None),
        ("25dRenderer-height-field-custom", '"value" * 2', 45, custom),
        ("25dRenderer-height-expression-shadow", 'CASE WHEN "kind" = \'a\' THEN 30 ELSE 10 END', 90, shadowed),
    ]:
        def one(name=name, height=height, angle=angle, setup=setup):
            vl = layer("polygons")
            r = Qgs25DRenderer()
            setup(r)
            vl.setRenderer(r)
            QgsExpressionContextUtils.setLayerVariable(vl, "qgis_25d_height", height)
            QgsExpressionContextUtils.setLayerVariable(vl, "qgis_25d_angle", angle)
            save_qml(vl, f"renderer-{name}")
        attempt(f"renderer {name}", one)


attempt("2.5D renderers", write_25d)


def write_wrappers():
    """Inverted polygon and merged feature renderers around other renderers, inside each other,
    with QGIS's "Merge polygons before rendering", and a merged feature renderer of lines."""
    def fill():
        return QgsSymbol.defaultSymbol(layer("polygons").geometryType())

    def cats():
        return QgsCategorizedSymbolRenderer("kind", [QgsRendererCategory(v, fill(), v) for v in ("a", "b")])

    def merged_first():
        r = QgsInvertedPolygonRenderer(QgsSingleSymbolRenderer(fill()))
        r.setPreprocessingEnabled(True)
        return r

    line = QgsSymbol.defaultSymbol(layer("lines").geometryType())
    for name, lname, make in [
        ("invertedPolygonRenderer-merged-first", "polygons", merged_first),
        ("invertedPolygonRenderer-categorizedSymbol", "polygons", lambda: QgsInvertedPolygonRenderer(cats())),
        ("invertedPolygonRenderer-mergedFeatureRenderer", "polygons",
         lambda: QgsInvertedPolygonRenderer(QgsMergedFeatureRenderer(QgsSingleSymbolRenderer(fill())))),
        ("mergedFeatureRenderer-invertedPolygonRenderer", "polygons",
         lambda: QgsMergedFeatureRenderer(QgsInvertedPolygonRenderer(QgsSingleSymbolRenderer(fill())))),
        ("mergedFeatureRenderer-categorizedSymbol", "polygons", lambda: QgsMergedFeatureRenderer(cats())),
        ("mergedFeatureRenderer-lines", "lines", lambda: QgsMergedFeatureRenderer(QgsSingleSymbolRenderer(line.clone()))),
    ]:
        def one(name=name, lname=lname, make=make):
            vl = layer(lname)
            vl.setRenderer(make())
            save_qml(vl, f"renderer-{name}")
        attempt(f"renderer {name}", one)


attempt("wrapping renderers", write_wrappers)


def write_heatmaps():
    """Heat map renderers with their radius, unit, weight, maximum, quality and ramp set, as
    QGIS's renderer widget sets them."""
    from qgis.core import QgsGradientStop, QgsPresetSchemeColorRamp

    def faded(r):
        # From transparent through orange to dark red, by the `value` field, 8 mm.
        ramp = QgsGradientColorRamp(QColor(255, 255, 178, 0), QColor(189, 0, 38), False, [QgsGradientStop(0.5, QColor(253, 141, 60))])
        r.setColorRamp(ramp)
        r.setRadius(8)
        r.setRadiusUnit(Qgis.RenderUnit.Millimeters)
        r.setWeightExpression("value")

    def map_units(r):
        # 200 map units (metres in EPSG:2056), a fixed maximum, the best quality, the default ramp.
        r.setRadius(200)
        r.setRadiusUnit(Qgis.RenderUnit.MapUnits)
        r.setMaximumValue(2.5)
        r.setRenderQuality(1)

    def preset(r):
        # 20 points, weighed by an expression, a preset ramp of three colours.
        r.setColorRamp(QgsPresetSchemeColorRamp([QColor(0, 0, 255, 0), QColor(0, 200, 0), QColor(255, 255, 0)]))
        r.setRadius(20)
        r.setRadiusUnit(Qgis.RenderUnit.Points)
        r.setWeightExpression('"value" / 10 + 1')

    for name, setup in [
        ("heatmapRenderer-weight-field-faded", faded),
        ("heatmapRenderer-map-units-fixed-max", map_units),
        ("heatmapRenderer-points-expression-preset", preset),
    ]:
        def one(name=name, setup=setup):
            vl = layer("points")
            r = QgsHeatmapRenderer()
            setup(r)
            vl.setRenderer(r)
            save_qml(vl, f"renderer-{name}")
        attempt(f"renderer {name}", one)


attempt("heat map renderers", write_heatmaps)


def write_point_groupings():
    """Point cluster and displacement renderers with their distance, symbols, placement and ring
    set, as QGIS's renderer widgets set them."""
    def cluster(r):
        # 5 mm apart; a blue 6 mm circle without an outline, the number in yellow at 4.8 mm.
        r.setTolerance(5)
        r.setToleranceUnit(Qgis.RenderUnit.Millimeters)
        sym = r.clusterSymbol()
        circle = sym.symbolLayer(0)
        circle.setColor(QColor(30, 100, 200))
        circle.setStrokeStyle(Qt.PenStyle.NoPen)
        circle.setSize(6)
        count = sym.symbolLayer(1)
        count.setColor(QColor(255, 230, 0))
        count.setSize(4.8)

    def rings(r):
        # 10 points apart on concentric rings 0.8 mm wide in blue, 1.5 mm more room, a green
        # 3 mm centre, each point labelled by its `name`.
        r.setTolerance(10)
        r.setToleranceUnit(Qgis.RenderUnit.Points)
        r.setPlacement(QgsPointDisplacementRenderer.Placement.ConcentricRings)
        r.setCircleWidth(0.8)
        r.setCircleColor(QColor(0, 0, 255))
        r.setCircleRadiusAddition(1.5)
        r.setLabelAttributeName("name")
        centre = r.centerSymbol().symbolLayer(0)
        centre.setColor(QColor(0, 160, 0))
        centre.setSize(3)

    def grid(r):
        # 0.001 map units apart on a grid with no lines, a square centre.
        r.setTolerance(0.001)
        r.setToleranceUnit(Qgis.RenderUnit.MapUnits)
        r.setPlacement(QgsPointDisplacementRenderer.Placement.Grid)
        r.setCircleColor(QColor(0, 0, 0, 0))
        r.centerSymbol().symbolLayer(0).setShape(Qgis.MarkerShape.Square)

    for name, make, setup in [
        ("pointCluster-symbol-mm", QgsPointClusterRenderer, cluster),
        ("pointDisplacement-rings-labels", QgsPointDisplacementRenderer, rings),
        ("pointDisplacement-grid-map-units", QgsPointDisplacementRenderer, grid),
    ]:
        def one(name=name, make=make, setup=setup):
            vl = layer("points")
            r = make()
            setup(r)
            vl.setRenderer(r)
            save_qml(vl, f"renderer-{name}")
        attempt(f"renderer {name}", one)


attempt("point cluster and displacement renderers", write_point_groupings)


# ---------------------------------------------------------------------------------------------
# Data-defined properties

def data_defined():
    vl = layer("points")
    sym = QgsSymbol.defaultSymbol(vl.geometryType())
    sl = sym.symbolLayer(0)
    sl.setDataDefinedProperty(QgsSymbolLayer.Property.Size, QgsProperty.fromField("value"))
    sl.setDataDefinedProperty(QgsSymbolLayer.Property.Angle, QgsProperty.fromField("angle"))
    sl.setDataDefinedProperty(QgsSymbolLayer.Property.FillColor, QgsProperty.fromExpression("CASE WHEN \"kind\" = 'a' THEN '#ff0000' ELSE '#0000ff' END"))
    vl.setRenderer(QgsSingleSymbolRenderer(sym))
    save_qml(vl, "datadefined-size-angle-color")


attempt("data-defined", data_defined)


# ---------------------------------------------------------------------------------------------
# Diagrams: pie by fields and by expressions, a histogram, a stacked bar and a text diagram; a pie
# and a histogram sized between two values (by an expression, and by a field).

def diagrams():
    def settings(attrs):
        s = QgsDiagramSettings()
        s.enabled = True
        s.categoryAttributes = attrs
        s.categoryColors = [QColor(c) for c in ("#e41a1c", "#377eb8", "#4daf4a", "#984ea3")[:len(attrs)]]
        s.categoryLabels = [a.strip('"') for a in attrs]
        s.size = QSizeF(12, 12)
        s.sizeType = Qgis.RenderUnit.Millimeters
        s.backgroundColor = QColor(255, 255, 255, 255)
        s.penColor = QColor("#333333")
        s.penWidth = 0.3
        s.barWidth = 3
        return s

    for name, kind, attrs, scaled in [
        ("pie", QgsPieDiagram, ['"value"', '"angle"'], False),
        ("pie-expression", QgsPieDiagram, ['"value"', '"angle" / 2', '"id"'], False),
        ("pie-scaled", QgsPieDiagram, ['"value"', '"angle"'], True),
        ("histogram-scaled", QgsHistogramDiagram, ['"value"', '"angle"'], True),
        ("histogram", QgsHistogramDiagram, ['"value"', '"angle"', '"id"'], False),
        ("stackedbar", QgsStackedBarDiagram, ['"value"', '"angle"'], False),
        ("text", QgsTextDiagram, ['"value"', '"angle"'], False),
    ]:
        vl = layer("polygons")
        s = settings(attrs)
        if scaled:
            r = QgsLinearlyInterpolatedDiagramRenderer()
            r.setLowerValue(0)
            r.setUpperValue(400)
            r.setLowerSize(QSizeF(0, 0))
            r.setUpperSize(QSizeF(20, 20))
            if name == "pie-scaled":
                r.setClassificationAttributeIsExpression(True)
                r.setClassificationAttributeExpression('"value" + "angle"')
            else:
                r.setClassificationField("value")
            s.scaleByArea = True
        else:
            r = QgsSingleCategoryDiagramRenderer()
        r.setDiagram(kind())
        r.setDiagramSettings(s)
        vl.setDiagramRenderer(r)
        vl.setDiagramLayerSettings(QgsDiagramLayerSettings())
        save_qml(vl, f"diagram-{name}")


attempt("diagrams", diagrams)


# ---------------------------------------------------------------------------------------------
# Labels

def label_settings(**kw):
    s = QgsPalLayerSettings()
    s.fieldName = "name"
    s.enabled = True
    fmt = QgsTextFormat()
    fmt.setSize(9)
    s.setFormat(fmt)
    for k, v in kw.items():
        setattr(s, k, v)
    return s


def save_labels(lname, name, s):
    vl = layer(lname)
    vl.setLabeling(QgsVectorLayerSimpleLabeling(s))
    vl.setLabelsEnabled(True)
    save_qml(vl, f"label-{name}")


def labels():
    attempt("label plain", lambda: save_labels("points", "plain", label_settings()))
    for p in Qgis.LabelPlacement:
        lname = {"Line": "lines", "Curved": "lines", "PerimeterCurved": "polygons", "Horizontal": "polygons", "Free": "polygons", "OutsidePolygons": "polygons"}.get(p.name, "points")
        attempt(f"label placement {p.name}", lambda p=p, lname=lname: save_labels(lname, f"placement-{p.name}", label_settings(placement=p)))

    def fmt_variant(name, edit, lname="points"):
        s = label_settings()
        f = s.format()
        edit(s, f)
        s.setFormat(f)
        attempt(f"label {name}", lambda: save_labels(lname, name, s))

    def buffer(s, f):
        b = QgsTextBufferSettings()
        b.setEnabled(True)
        b.setSize(1.5)
        b.setColor(QColor("#ffee00"))
        f.setBuffer(b)
    fmt_variant("buffer", buffer)

    def background(s, f):
        b = QgsTextBackgroundSettings()
        b.setEnabled(True)
        b.setFillColor(QColor("#ddeeff"))
        f.setBackground(b)
    fmt_variant("background", background)

    def shadow(s, f):
        sh = QgsTextShadowSettings()
        sh.setEnabled(True)
        f.setShadow(sh)
    fmt_variant("shadow", shadow)

    def font(s, f):
        from qgis.PyQt.QtGui import QFont
        q = QFont("Liberation Sans Narrow")
        q.setItalic(True)
        q.setBold(True)
        q.setLetterSpacing(QFont.SpacingType.AbsoluteSpacing, 1.5)
        q.setWordSpacing(3)
        f.setFont(q)
        f.setNamedStyle("Bold Italic")
        f.setSizeUnit(Qgis.RenderUnit.MapUnits)
        f.setSize(20)
        f.setColor(QColor("#336699"))
        f.setOpacity(0.8)
    fmt_variant("font-spacing-units", font)

    def wrap(s, f):
        s.wrapChar = " "
        s.autoWrapLength = 10
        s.multilineAlign = Qgis.LabelMultiLineAlignment.Center
    fmt_variant("wrap", wrap)

    def expression(s, f):
        s.fieldName = "\"name\" || ' (' || to_string(\"value\") || ')'"
        s.isExpression = True
    fmt_variant("expression-text", expression)

    def offsets(s, f):
        s.placement = Qgis.LabelPlacement.OverPoint
        s.quadOffset = Qgis.LabelQuadrantPosition.AboveRight
        s.xOffset = 2
        s.yOffset = -1
        s.dist = 3
    fmt_variant("offset-quadrant", offsets)

    def dd(s, f):
        p = s.dataDefinedProperties()
        p.setProperty(QgsPalLayerSettings.Property.LabelRotation, QgsProperty.fromField("angle"))
        p.setProperty(QgsPalLayerSettings.Property.Size, QgsProperty.fromExpression("\"value\" / 5 + 6"))
        p.setProperty(QgsPalLayerSettings.Property.Color, QgsProperty.fromField("kind"))
        s.setDataDefinedProperties(p)
    fmt_variant("data-defined", dd)

    def scale(s, f):
        s.scaleVisibility = True
        s.minimumScale = 50000
        s.maximumScale = 1000
        s.priority = 8
        s.obstacle = True
    fmt_variant("scale-priority-obstacle", scale)

    def repeat(s, f):
        s.placement = Qgis.LabelPlacement.Curved
        s.repeatDistance = 30
        s.maxCurvedCharAngleIn = 20
        s.maxCurvedCharAngleOut = -20
        s.lineSettings().setOverrunDistance(5)
    fmt_variant("line-repeat-overrun-angles", repeat, "lines")

    for c in QgsApplication.calloutRegistry().calloutTypes():
        def callout(s, f, c=c):
            co = QgsApplication.calloutRegistry().createCallout(c)
            co.setEnabled(True)
            s.setCallout(co)
        fmt_variant(f"callout-{c}", callout)

    def rules():
        vl = layer("points")
        root = QgsRuleBasedLabeling.Rule(None)
        r1 = QgsRuleBasedLabeling.Rule(label_settings(), 0, 0, "\"kind\" = 'a'", "a")
        r2 = QgsRuleBasedLabeling.Rule(label_settings(), 50000, 1000, "\"value\" > 20", "big")
        r3 = QgsRuleBasedLabeling.Rule(label_settings(), 0, 0, "ELSE", "else")
        group = QgsRuleBasedLabeling.Rule(None, 0, 0, "\"value\" < 70", "group")
        group.appendChild(QgsRuleBasedLabeling.Rule(label_settings(), 0, 0, "\"kind\" = 'b'", "inner"))
        for r in (r1, r2, r3, group):
            root.appendChild(r)
        vl.setLabeling(QgsRuleBasedLabeling(root))
        vl.setLabelsEnabled(True)
        save_qml(vl, "label-rule-based")
    attempt("label rule-based", rules)


attempt("labels", labels)


# Layer settings in a style: opacity, blending, scale range, reference scale, subset.
def layer_settings():
    vl = layer("polygons")
    vl.setOpacity(0.5)
    from qgis.PyQt.QtGui import QPainter
    vl.setBlendMode(QPainter.CompositionMode.CompositionMode_Multiply)
    vl.setScaleBasedVisibility(True)
    vl.setMinimumScale(100000)
    vl.setMaximumScale(500)
    vl.renderer().setReferenceScale(25000)
    vl.setSubsetString("\"value\" > 10")
    save_qml(vl, "layer-opacity-blend-scale-reference-subset")


attempt("layer settings", layer_settings)


# ---------------------------------------------------------------------------------------------
# Raster renderers

def raster_styles():
    def save(rl, name):
        msg, ok = rl.saveNamedStyle(os.path.join(OUT, "qml", f"raster-{name}.qml"))
        if not ok:
            raise RuntimeError(msg)

    def gray():
        rl = raster()
        rl.setRenderer(QgsSingleBandGrayRenderer(rl.dataProvider(), 1))
        save(rl, "singlebandgray")
    attempt("raster gray", gray)
    for kind in ("Interpolated", "Discrete", "Exact"):
        def pseudo(kind=kind):
            rl = raster()
            sh = QgsRasterShader()
            crs = QgsColorRampShader(400, 600, QgsGradientColorRamp(QColor("#2b83ba"), QColor("#d7191c")), getattr(QgsColorRampShader.Type, kind))
            crs.setColorRampItemList([QgsColorRampShader.ColorRampItem(400, QColor("#2b83ba"), "low"), QgsColorRampShader.ColorRampItem(500, QColor("#ffffbf"), "mid"), QgsColorRampShader.ColorRampItem(600, QColor("#d7191c"), "high")])
            sh.setRasterShaderFunction(crs)
            rl.setRenderer(QgsSingleBandPseudoColorRenderer(rl.dataProvider(), 1, sh))
            save(rl, f"singlebandpseudocolor-{kind.lower()}")
        attempt(f"raster pseudocolor {kind}", pseudo)

    def multi():
        rl = raster()
        rl.setRenderer(QgsMultiBandColorRenderer(rl.dataProvider(), 1, 2, 3))
        rl.brightnessFilter().setBrightness(20)
        rl.brightnessFilter().setContrast(10)
        rl.hueSaturationFilter().setSaturation(-30)
        rl.resampleFilter().setZoomedInResampler(None)
        save(rl, "multibandcolor-brightness-saturation")
    attempt("raster multiband", multi)

    def paletted():
        rl = raster()
        classes = [QgsPalettedRasterRenderer.Class(400, QColor("#ff0000"), "a"), QgsPalettedRasterRenderer.Class(450, QColor("#00ff00"), "b")]
        rl.setRenderer(QgsPalettedRasterRenderer(rl.dataProvider(), 1, classes))
        save(rl, "paletted")
    attempt("raster paletted", paletted)

    def hill():
        rl = raster()
        rl.setRenderer(QgsHillshadeRenderer(rl.dataProvider(), 1, 315, 45))
        save(rl, "hillshade")
    attempt("raster hillshade", hill)

    def contour():
        rl = raster()
        rl.setRenderer(QgsRasterContourRenderer(rl.dataProvider()))
        save(rl, "contour")
    attempt("raster contour", contour)

    def single_color():
        rl = raster()
        rl.setRenderer(__import__("qgis.core", fromlist=["x"]).QgsSingleColorRasterRenderer(rl.dataProvider(), 1, QColor("#884400")) if hasattr(__import__("qgis.core", fromlist=["x"]), "QgsSingleColorRasterRenderer") else None)
        save(rl, "singlecolor")
    attempt("raster single color", single_color)

    def opacity():
        rl = raster()
        rl.renderer().setOpacity(0.4)
        rl.setBlendMode(__import__("qgis.PyQt.QtGui", fromlist=["QPainter"]).QPainter.CompositionMode.CompositionMode_Multiply)
        save(rl, "opacity-blend")
    attempt("raster opacity", opacity)


attempt("raster styles", raster_styles)


# ---------------------------------------------------------------------------------------------
# Projects

def new_project():
    p = QgsProject.instance()
    p.clear()
    p.setCrs(CRS)
    p.setTitle("corpus")
    return p


def save_project(p, name):
    path = os.path.join(OUT, "qgs", f"{name}.qgs")
    if not p.write(path):
        raise RuntimeError(p.error())


# Raster image markers (#2266): a PNG and a JPEG, in a file and embedded; sizes in each unit,
# rotation, an offset, anchor points, a fixed aspect ratio, opacity, and markers along a line.
# Each style also has a layer in `raster-markers.qgs`, which names the image files relative to it.
def marker_images():
    from qgis.PyQt.QtGui import QImage
    png = QImage(32, 16, QImage.Format.Format_ARGB32)
    png.fill(QColor(0, 0, 0, 0))
    paint = QPainter(png)
    paint.fillRect(0, 0, 16, 16, QColor(200, 30, 30))
    paint.fillRect(16, 0, 16, 8, QColor(30, 90, 200))
    paint.end()
    png.save(os.path.join(OUT, "data", "marker.png"))
    jpg = QImage(24, 24, QImage.Format.Format_RGB32)
    jpg.fill(QColor(30, 150, 60))
    paint = QPainter(jpg)
    paint.fillRect(0, 0, 12, 12, QColor(240, 200, 0))
    paint.end()
    jpg.save(os.path.join(OUT, "data", "marker.jpg"), "JPG", 90)


attempt("marker images", marker_images)


def raster_marker_layer(path, size=6, unit=Qgis.RenderUnit.Millimeters, angle=0, offset=None, anchor=None, ratio=0, opacity=1):
    from qgis.core import QgsRasterMarkerSymbolLayer
    from qgis.PyQt.QtCore import QPointF
    sl = QgsRasterMarkerSymbolLayer(path)
    sl.setSize(size)
    sl.setSizeUnit(unit)
    sl.setAngle(angle)
    if offset:
        sl.setOffset(QPointF(*offset))
        sl.setOffsetUnit(Qgis.RenderUnit.Millimeters)
    if anchor:
        sl.setHorizontalAnchorPoint(getattr(Qgis.HorizontalAnchorPoint, anchor[0]))
        sl.setVerticalAnchorPoint(getattr(Qgis.VerticalAnchorPoint, anchor[1]))
    sl.setFixedAspectRatio(ratio)
    sl.setOpacity(opacity)
    return sl


def raster_marker_styles():
    import base64
    png = os.path.join(OUT, "data", "marker.png")
    jpg = os.path.join(OUT, "data", "marker.jpg")
    with open(png, "rb") as fh:
        embedded = "base64:" + base64.b64encode(fh.read()).decode("ascii")
    return {
        "png": lambda: raster_marker_layer(png),
        "jpeg": lambda: raster_marker_layer(jpg),
        "embedded": lambda: raster_marker_layer(embedded),
        "size-points": lambda: raster_marker_layer(png, 18, Qgis.RenderUnit.Points),
        "size-pixels": lambda: raster_marker_layer(png, 24, Qgis.RenderUnit.Pixels),
        "size-map-units": lambda: raster_marker_layer(png, 60, Qgis.RenderUnit.MapUnits),
        "rotated": lambda: raster_marker_layer(png, angle=30),
        "offset": lambda: raster_marker_layer(png, offset=(3, -2)),
        "anchor-top-left": lambda: raster_marker_layer(png, anchor=("Left", "Top")),
        "anchor-bottom-right": lambda: raster_marker_layer(png, anchor=("Right", "Bottom")),
        "fixed-aspect-ratio": lambda: raster_marker_layer(png, ratio=1.0),
        "opacity": lambda: raster_marker_layer(png, opacity=0.5),
    }


def marker_symbol(make):
    from qgis.core import QgsMarkerSymbol
    return QgsMarkerSymbol([make()])


def markers_along_a_line(make):
    from qgis.core import QgsLineSymbol, QgsMarkerLineSymbolLayer
    ml = QgsMarkerLineSymbolLayer(True, 8)
    ml.setSubSymbol(marker_symbol(make))
    return QgsLineSymbol([ml])


def scrub_qml(name):
    # Image files relative to the style's folder, as in the projects (scrub.py).
    path = os.path.join(OUT, "qml", f"{name}.qml")
    with open(path, encoding="utf-8") as fh:
        text = fh.read()
    with open(path, "w", encoding="utf-8") as fh:
        fh.write(text.replace(os.path.join(OUT, "data") + "/", "../data/"))


def raster_markers():
    styles = raster_marker_styles()
    p = new_project()
    for name, make in styles.items():
        vl = layer("points")
        vl.setRenderer(QgsSingleSymbolRenderer(marker_symbol(make)))
        save_qml(vl, f"symbol-raster-marker-{name}")
        scrub_qml(f"symbol-raster-marker-{name}")
        vl.setName(f"raster marker {name}")
        p.addMapLayer(vl)
    vl = layer("lines")
    vl.setRenderer(QgsSingleSymbolRenderer(markers_along_a_line(styles["png"])))
    save_qml(vl, "symbol-raster-marker-along-a-line")
    scrub_qml("symbol-raster-marker-along-a-line")
    vl.setName("raster markers along a line")
    p.addMapLayer(vl)
    save_project(p, "raster-markers")


attempt("raster markers", raster_markers)


# SVG markers (#2266): an SVG with QGIS's parameters (`param(fill)` and the like) and one without,
# in a file and embedded, one from QGIS's own library; colours with alpha and an outline width;
# sizes in each unit, rotation, an offset, anchor points, a fixed aspect ratio, opacity, and
# markers along a line. Each style also has a layer in `svg-markers.qgs`, which names the SVG files
# relative to it.
SVG_ICON = """<svg xmlns="http://www.w3.org/2000/svg" width="32" height="16" viewBox="0 0 32 16">
  <rect width="16" height="16" fill="#c81e1e"/>
  <rect x="16" width="16" height="8" fill="#1e5ac8"/>
</svg>
"""

SVG_PARAMS = """<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10" viewBox="0 0 200 100">
  <path d="M10 90 L100 10 L190 90 Z" fill="param(fill) #ff0000" fill-opacity="param(fill-opacity)"
    stroke="param(outline) #000000" stroke-opacity="param(outline-opacity)" stroke-width="param(outline-width) 2"/>
  <rect x="20" y="20" width="40" height="30"
    style="fill:param(fill);stroke:param(outline);stroke-width:param(outline-width)"/>
</svg>
"""


def svg_marker_images():
    for name, text in (("icon.svg", SVG_ICON), ("marker.svg", SVG_PARAMS)):
        with open(os.path.join(OUT, "data", name), "w", encoding="utf-8") as fh:
            fh.write(text)


attempt("SVG marker images", svg_marker_images)


def svg_marker_layer(path, size=6, unit=Qgis.RenderUnit.Millimeters, angle=0, offset=None, anchor=None, ratio=0,
                     fill=(30, 150, 60), stroke=(40, 40, 40), width=0.4):
    from qgis.core import QgsSvgMarkerSymbolLayer
    from qgis.PyQt.QtCore import QPointF
    sl = QgsSvgMarkerSymbolLayer(path)
    sl.setSize(size)
    sl.setSizeUnit(unit)
    sl.setAngle(angle)
    sl.setFillColor(QColor(*fill))
    sl.setStrokeColor(QColor(*stroke))
    sl.setStrokeWidth(width)
    sl.setStrokeWidthUnit(Qgis.RenderUnit.Millimeters)
    if offset:
        sl.setOffset(QPointF(*offset))
        sl.setOffsetUnit(Qgis.RenderUnit.Millimeters)
    if anchor:
        sl.setHorizontalAnchorPoint(getattr(Qgis.HorizontalAnchorPoint, anchor[0]))
        sl.setVerticalAnchorPoint(getattr(Qgis.VerticalAnchorPoint, anchor[1]))
    sl.setFixedAspectRatio(ratio)
    return sl


def svg_marker_styles():
    import base64
    icon = os.path.join(OUT, "data", "icon.svg")
    params = os.path.join(OUT, "data", "marker.svg")
    with open(icon, "rb") as fh:
        embedded = "base64:" + base64.b64encode(fh.read()).decode("ascii")
    library = os.path.join(QgsApplication.pkgDataPath(), "svg", "arrows", "Arrow_01.svg")
    return {
        "no-params": lambda: svg_marker_layer(icon),
        "embedded": lambda: svg_marker_layer(embedded),
        "library": lambda: svg_marker_layer(library),
        "params": lambda: svg_marker_layer(params),
        "params-alpha": lambda: svg_marker_layer(params, fill=(30, 150, 60, 128), stroke=(200, 30, 30, 128)),
        "params-outline-width": lambda: svg_marker_layer(params, width=1.2),
        "size-points": lambda: svg_marker_layer(icon, 18, Qgis.RenderUnit.Points),
        "size-pixels": lambda: svg_marker_layer(icon, 24, Qgis.RenderUnit.Pixels),
        "size-map-units": lambda: svg_marker_layer(icon, 60, Qgis.RenderUnit.MapUnits),
        "rotated": lambda: svg_marker_layer(icon, angle=30),
        "offset": lambda: svg_marker_layer(icon, offset=(3, -2)),
        "anchor-top-left": lambda: svg_marker_layer(icon, anchor=("Left", "Top")),
        "anchor-bottom-right": lambda: svg_marker_layer(icon, anchor=("Right", "Bottom")),
        "fixed-aspect-ratio": lambda: svg_marker_layer(icon, ratio=1.0),
        "opacity": lambda: svg_marker_layer(icon),
    }


def svg_markers():
    styles = svg_marker_styles()
    p = new_project()
    for name, make in styles.items():
        symbol = marker_symbol(make)
        # An SVG marker layer has no opacity of its own, as a raster one has: the symbol's.
        if name == "opacity":
            symbol.setOpacity(0.5)
        vl = layer("points")
        vl.setRenderer(QgsSingleSymbolRenderer(symbol))
        save_qml(vl, f"symbol-svg-marker-{name}")
        scrub_qml(f"symbol-svg-marker-{name}")
        vl.setName(f"SVG marker {name}")
        p.addMapLayer(vl)
    vl = layer("lines")
    vl.setRenderer(QgsSingleSymbolRenderer(markers_along_a_line(styles["no-params"])))
    save_qml(vl, "symbol-svg-marker-along-a-line")
    scrub_qml("symbol-svg-marker-along-a-line")
    vl.setName("SVG markers along a line")
    p.addMapLayer(vl)
    save_project(p, "svg-markers")


attempt("SVG markers", svg_markers)


# Each provider: one layer (offline ones valid, services and databases written as configured).
PROVIDERS = [
    ("ogr-gpkg", lambda: QgsVectorLayer(f"{GPKG}|layername=points", "ogr gpkg", "ogr")),
    ("gdal-geotiff", lambda: QgsRasterLayer(TIF, "gdal tif", "gdal")),
    ("memory", lambda: memory_layer()),
    ("delimitedtext-xy", lambda: QgsVectorLayer(f"file://{csv('xy')}?type=csv&xField=x&yField=y&crs=EPSG:2056", "csv xy", "delimitedtext")),
    ("delimitedtext-wkt", lambda: QgsVectorLayer(f"file://{csv('wkt')}?type=csv&wktField=wkt&crs=EPSG:2056", "csv wkt", "delimitedtext")),
    ("spatialite", lambda: spatialite_layer()),
    ("virtual", lambda: QgsVectorLayer(f"?layer=ogr:{GPKG}|layername=points:pts&query=SELECT * FROM pts WHERE value > 20", "virtual", "virtual")),
    ("wms", lambda: QgsRasterLayer("contextualWMSLegend=0&crs=EPSG:2056&dpiMode=7&format=image/png&layers=ch.swisstopo.pixelkarte-farbe&styles&url=https://wms.geo.admin.ch/", "wms", "wms")),
    ("xyz", lambda: QgsRasterLayer("type=xyz&url=https://tile.openstreetmap.org/%7Bz%7D/%7Bx%7D/%7By%7D.png&zmax=19&zmin=0", "xyz", "wms")),
    ("wfs", lambda: QgsVectorLayer("pagingEnabled='true' srsname='EPSG:2056' typename='ms:roads' url='https://example.invalid/wfs' version='2.0.0'", "wfs", "WFS")),
    ("wcs", lambda: QgsRasterLayer("cache=PreferNetwork&crs=EPSG:2056&format=GTiff&identifier=dem&url=https://example.invalid/wcs", "wcs", "wcs")),
    ("arcgisfeatureserver", lambda: QgsVectorLayer("crs='EPSG:2056' url='https://example.invalid/arcgis/rest/services/Roads/FeatureServer/0'", "afs", "arcgisfeatureserver")),
    ("arcgismapserver", lambda: QgsRasterLayer("crs='EPSG:2056' format='PNG32' layer='0' url='https://example.invalid/arcgis/rest/services/Topo/MapServer'", "ams", "arcgismapserver")),
    # Web services the importer adds through RustGIS's service commands (#882 piece 10b).
    ("oapif", lambda: QgsVectorLayer("typename='roads' url='https://example.invalid/ogcapi'", "oapif", "OAPIF")),
    ("wfs-filtered", lambda: QgsVectorLayer("sql='SELECT * FROM roads WHERE kind = \\'a\\'' typename='ms:roads' url='https://example.invalid/wfs' version='2.0.0'", "wfs filtered", "WFS")),
    ("arcgisimageserver", lambda: QgsRasterLayer("crs='EPSG:2056' format='png' url='https://example.invalid/arcgis/rest/services/Elev/ImageServer'", "ais", "arcgisimageserver")),
    ("arcgisvectortileservice", lambda: vector_tiles("serviceType=arcgis&type=xyz&url=https://example.invalid/arcgis/rest/services/Base/VectorTileServer", "avts")),
    ("wmts", lambda: QgsRasterLayer("crs=EPSG:2056&format=image/png&layers=roads&styles=default&tileMatrixSet=EPSG:2056&url=https://example.invalid/wmts/WMTSCapabilities.xml", "wmts", "wms")),
    ("vectortile", lambda: __import__("qgis.core", fromlist=["QgsVectorTileLayer"]).QgsVectorTileLayer("type=xyz&url=https://example.invalid/tiles/%7Bz%7D/%7Bx%7D/%7By%7D.pbf&zmax=14&zmin=0", "vector tiles")),
    ("postgres", lambda: QgsVectorLayer("dbname='gis' host=db.invalid port=5432 user='me' password='secret' sslmode=disable key='id' srid=2056 type=Point table=\"public\".\"towns\" (geom)", "postgis", "postgres")),
    ("mssql", lambda: QgsVectorLayer("dbname='gis' host=db.invalid user='me' password='secret' srid=2056 type=Point table=\"dbo\".\"towns\" (geom)", "mssql", "mssql")),
    ("gpx", lambda: QgsVectorLayer(f"{gpx()}?type=waypoint", "gpx", "gpx")),
    # Vector tiles from an MBTiles file, a PMTiles archive and with a MapLibre style; raster tiles
    # from an MBTiles file (the files needn't be there: QGIS writes the layers as configured).
    ("mbtilesvectortiles", lambda: vector_tiles(f"type=mbtiles&url={os.path.join(OUT, 'data', 'tiles.mbtiles')}", "mbtiles")),
    ("pmtiles", lambda: vector_tiles(f"type=xyz&url=file://{os.path.join(OUT, 'data', 'tiles.pmtiles')}", "pmtiles")),
    ("vectortile-style", lambda: vector_tiles("styleUrl=https://example.invalid/style.json&type=xyz&url=https://example.invalid/tiles/%7Bz%7D/%7Bx%7D/%7By%7D.pbf&zmax=14&zmin=0", "styled")),
    ("mbtiles-raster", lambda: QgsRasterLayer(f"type=mbtiles&url={os.path.join(OUT, 'data', 'raster.mbtiles')}", "mbtiles raster", "wms")),
    ("gpx-track", lambda: QgsVectorLayer(f"{gpx()}?type=track", "gpx track", "gpx")),
    # A virtual layer on another of the project's layers, and one RustGIS doesn't read as a layer.
    ("virtual-ref", lambda: virtual_ref()),
    ("virtual-grouped", lambda: QgsVectorLayer(f"?layer=ogr:{GPKG}|layername=points:pts&query=SELECT kind, count(*) AS n FROM pts GROUP BY kind", "virtual grouped", "virtual")),
]


def vector_tiles(uri, name):
    from qgis.core import QgsVectorTileLayer
    return QgsVectorTileLayer(uri, name)


def virtual_ref():
    base = QgsVectorLayer(f"{GPKG}|layername=points", "points", "ogr")
    QgsProject.instance().addMapLayer(base)
    return [base, QgsVectorLayer(f"?layer_ref={base.id()}:pts&query=SELECT * FROM pts WHERE value > 20", "virtual ref", "virtual")]


def memory_layer():
    vl = QgsVectorLayer("Point?crs=EPSG:2056&field=name:string(20)&field=n:integer", "memory", "memory")
    f = QgsFeature(vl.fields())
    f.setGeometry(QgsGeometry.fromPointXY(QgsPointXY(2697000, 1261800)))
    f.setAttributes(["one", 1])
    vl.dataProvider().addFeatures([f])
    return vl


def csv(kind):
    path = os.path.join(OUT, "data", f"points-{kind}.csv")
    with open(path, "w") as fh:
        if kind == "xy":
            fh.write("name,x,y\nA,2697000,1261800\nB,2697100,1261900\n")
        else:
            fh.write("name,wkt\nA,POINT(2697000 1261800)\nB,\"LINESTRING(2697000 1261800, 2697100 1261900)\"\n")
    return path


def gpx():
    path = os.path.join(OUT, "data", "waypoints.gpx")
    with open(path, "w") as fh:
        fh.write('<?xml version="1.0"?><gpx version="1.1" creator="corpus" xmlns="http://www.topografix.com/GPX/1/1"><wpt lat="47.5" lon="8.73"><name>A</name></wpt></gpx>\n')
    return path


def spatialite_layer():
    path = os.path.join(OUT, "data", "sample.sqlite")
    src = layer("points")
    opts = QgsVectorFileWriter.SaveVectorOptions()
    opts.driverName = "SQLite"
    opts.datasourceOptions = ["SPATIALITE=YES"]
    opts.layerName = "points"
    QgsVectorFileWriter.writeAsVectorFormatV3(src, path, QgsProject.instance().transformContext(), opts)
    return QgsVectorLayer(f"dbname='{path}' table=\"points\" (GEOMETRY)", "spatialite", "spatialite")


def providers():
    for name, make in PROVIDERS:
        def one(name=name, make=make):
            p = new_project()
            made = make()
            for lyr in made if isinstance(made, list) else [made]:
                p.addMapLayer(lyr)
                if not lyr.isValid():
                    log(f"        (provider {name}: layer {lyr.name()} written, not valid here)")
            save_project(p, f"provider-{name}")
        attempt(f"provider {name}", one)


attempt("providers", providers)


# Project structure: groups, a mutually exclusive group, themes, bookmarks, variables, relations,
# joins, a virtual field, time settings, a raster, a layer's style with several styles.
def structure():
    p = new_project()
    pts, lines, polys, dem = layer("points"), layer("lines"), layer("polygons"), raster()
    for lyr in (pts, lines, polys, dem):
        p.addMapLayer(lyr, False)
    root = p.layerTreeRoot()
    g = root.addGroup("Group")
    g.addLayer(pts)
    sub = g.addGroup("Exclusive")
    sub.setIsMutuallyExclusive(True)
    sub.addLayer(lines)
    sub.addLayer(polys)
    root.addLayer(dem).setItemVisibilityChecked(False)
    g.setCustomProperty("note", "a group property")
    themes = p.mapThemeCollection()
    themes.insert("Only points", QgsMapThemeCollection.createThemeFromCurrentState(root, __import__("qgis.core", fromlist=["QgsLayerTreeModel"]).QgsLayerTreeModel(root)))
    bm = QgsBookmark()
    bm.setId("bm")
    bm.setName("Old town")
    bm.setExtent(QgsReferencedRectangle(QgsRectangle(2696400, 1261250, 2698200, 1262350), CRS))
    p.bookmarkManager().addBookmark(bm)
    QgsExpressionContextUtils.setProjectVariable(p, "sheet", "1072")
    rel = QgsRelation()
    rel.setId("lines_points")
    rel.setName("lines to points")
    rel.setReferencingLayer(lines.id())
    rel.setReferencedLayer(pts.id())
    rel.addFieldPair("id", "id")
    p.relationManager().addRelation(rel)
    join = QgsVectorLayerJoinInfo()
    join.setJoinLayer(pts)
    join.setJoinFieldName("id")
    join.setTargetFieldName("id")
    join.setPrefix("pt_")
    polys.addJoin(join)
    polys.addExpressionField("\"value\" * 2", QgsField("double_value", QMetaType.Type.Double))
    tp = pts.temporalProperties()
    tp.setIsActive(True)
    tp.setMode(Qgis.VectorTemporalMode.FeatureDateTimeInstantFromField)
    tp.setStartField("day")
    pts.styleManager().addStyleFromLayer("second style")
    p.viewSettings().setDefaultViewExtent(QgsReferencedRectangle(QgsRectangle(2696400, 1261250, 2698200, 1262350), CRS))
    md = p.metadata()
    md.setAuthor("corpus")
    md.setAbstract("Project structure variants")
    p.setMetadata(md)
    save_project(p, "structure-groups-themes-bookmarks-variables-relations-joins-time")


attempt("structure", structure)


# A print layout with every item type, and an atlas.
def layouts():
    p = new_project()
    pts, polys = layer("points"), layer("polygons")
    p.addMapLayers([pts, polys])
    lay = QgsPrintLayout(p)
    lay.initializeDefaults()
    lay.setName("Every item")
    m = QgsLayoutItemMap(lay)
    m.attemptMove(QgsLayoutPoint(10, 10, Qgis.LayoutUnit.Millimeters))
    m.attemptResize(QgsLayoutSize(180, 120, Qgis.LayoutUnit.Millimeters))
    m.setExtent(QgsRectangle(2696400, 1261250, 2698200, 1262350))
    lay.addLayoutItem(m)
    lbl = QgsLayoutItemLabel(lay)
    lbl.setText("Title [% @project_title %]")
    lay.addLayoutItem(lbl)
    leg = QgsLayoutItemLegend(lay)
    leg.setLinkedMap(m)
    lay.addLayoutItem(leg)
    sb = QgsLayoutItemScaleBar(lay)
    sb.setLinkedMap(m)
    sb.applyDefaultSize()
    lay.addLayoutItem(sb)
    north = QgsLayoutItemPicture(lay)
    north.setLinkedMap(m)
    lay.addLayoutItem(north)
    shape = QgsLayoutItemShape(lay)
    shape.setShapeType(QgsLayoutItemShape.Shape.Ellipse)
    lay.addLayoutItem(shape)
    from qgis.PyQt.QtGui import QPolygonF
    from qgis.PyQt.QtCore import QPointF
    lay.addLayoutItem(QgsLayoutItemPolygon(QPolygonF([QPointF(0, 0), QPointF(10, 0), QPointF(5, 8)]), lay))
    lay.addLayoutItem(QgsLayoutItemPolyline(QPolygonF([QPointF(0, 0), QPointF(10, 5)]), lay))
    lay.addLayoutItem(QgsLayoutItemMarker(lay))
    table = QgsLayoutItemAttributeTable.create(lay)
    table.setVectorLayer(pts)
    lay.addMultiFrame(table)
    frame = QgsLayoutFrame(lay, table)
    frame.attemptResize(QgsLayoutSize(80, 40, Qgis.LayoutUnit.Millimeters))
    table.addFrame(frame)
    html = QgsLayoutItemHtml.create(lay)
    html.setContentMode(QgsLayoutItemHtml.ContentMode.ManualHtml)
    html.setHtml("<b>html</b>")
    lay.addMultiFrame(html)
    hframe = QgsLayoutFrame(lay, html)
    html.addFrame(hframe)
    atlas = lay.atlas()
    atlas.setCoverageLayer(polys)
    atlas.setEnabled(True)
    m.setAtlasDriven(True)
    p.layoutManager().addLayout(lay)
    save_project(p, "layout-every-item-atlas")


attempt("layouts", layouts)


# Print layouts as map sheets (piece 12a): an A4 landscape sheet of two pages with a framed map
# turned 10°, a title and a note (fonts, colours, alignment, margins, a turned one, an expression),
# a picture, a rounded rectangle, an ellipse, a triangle and a line, items placed in cm, in and pt,
# a hidden item, one excluded from exports, two grouped and a translucent one; and a Letter
# portrait sheet in inches. Each is also exported to `renders/` as a PNG at 96 dpi, for comparing
# RustGIS's import with QGIS's own drawing (not part of the corpus).
def layout_sheets():
    from qgis.core import QgsLayoutItemPage, QgsLayoutItemGroup, QgsLayoutExporter, QgsTextFormat, QgsFillSymbol, QgsLineSymbol
    from qgis.PyQt.QtGui import QPolygonF, QFont
    from qgis.PyQt.QtCore import QPointF, Qt
    mm, cm, inch, pt = (Qgis.LayoutUnit.Millimeters, Qgis.LayoutUnit.Centimeters, Qgis.LayoutUnit.Inches, Qgis.LayoutUnit.Points)
    p = new_project()
    # (Clearing the project keeps an earlier project's polymorphic relations.)
    p.relationManager().setPolymorphicRelations([])
    p.setTitle("Sheets")
    pts, polys = layer("points"), layer("polygons")
    p.addMapLayers([pts, polys])

    def label(lay, text, x, y, w, h, unit=mm, size=12, bold=False, color=QColor(0, 0, 0), halign=Qt.AlignmentFlag.AlignLeft, valign=Qt.AlignmentFlag.AlignTop, rotation=0, margin=None):
        lbl = QgsLayoutItemLabel(lay)
        lbl.setText(text)
        fmt = QgsTextFormat()
        font = QFont("DejaVu Sans")
        font.setBold(bold)
        fmt.setFont(font)
        fmt.setSize(size)
        fmt.setColor(color)
        lbl.setTextFormat(fmt)
        lbl.setHAlign(halign)
        lbl.setVAlign(valign)
        if margin is not None:
            lbl.setMarginX(margin[0])
            lbl.setMarginY(margin[1])
        lay.addLayoutItem(lbl)
        lbl.attemptMove(QgsLayoutPoint(x, y, unit))
        lbl.attemptResize(QgsLayoutSize(w, h, unit))
        lbl.setItemRotation(rotation)
        return lbl

    lay = QgsPrintLayout(p)
    lay.initializeDefaults()
    lay.setName("Sheet A4")
    lay.pageCollection().page(0).setPageSize("A4", QgsLayoutItemPage.Orientation.Landscape)
    second = QgsLayoutItemPage(lay)
    second.setPageSize("A4", QgsLayoutItemPage.Orientation.Landscape)
    lay.pageCollection().addPage(second)
    m = QgsLayoutItemMap(lay)
    lay.addLayoutItem(m)
    m.attemptMove(QgsLayoutPoint(10, 25, mm))
    m.attemptResize(QgsLayoutSize(200, 150, mm))
    m.setExtent(QgsRectangle(2696300, 1261200, 2698000, 1262475))
    m.setMapRotation(10)
    m.setFrameEnabled(True)
    m.setFrameStrokeColor(QColor(40, 40, 120))
    m.setFrameStrokeWidth(QgsLayoutMeasurement(0.6, mm))
    m.setBackgroundColor(QColor(235, 245, 255))
    label(lay, "Sample sheet", 10, 5, 200, 15, size=20, bold=True, color=QColor(20, 60, 140), halign=Qt.AlignmentFlag.AlignHCenter, valign=Qt.AlignmentFlag.AlignVCenter)
    label(lay, "Made [% format_date(now(), 'yyyy-MM-dd') %] for [% @project_title %]", 21.5, 20.1, 7, 0.8, unit=cm, size=9, color=QColor(90, 90, 90), halign=Qt.AlignmentFlag.AlignRight, margin=(1, 0.5))
    note = label(lay, "Turned note", 230, 120, 50, 10, size=11, rotation=-30)
    note.setBackgroundEnabled(True)
    note.setBackgroundColor(QColor(255, 250, 200))
    note.setFrameEnabled(True)
    note.setFrameStrokeColor(QColor(160, 120, 0))
    pic = QgsLayoutItemPicture(lay)
    pic.setPicturePath(os.path.join(OUT, "data", "picture.png"))
    pic.setResizeMode(QgsLayoutItemPicture.ResizeMode.ZoomResizeFrame)
    lay.addLayoutItem(pic)
    pic.attemptMove(QgsLayoutPoint(8.9, 0.4, inch))
    pic.attemptResize(QgsLayoutSize(1.6, 0.8, inch))
    rect = QgsLayoutItemShape(lay)
    rect.setShapeType(QgsLayoutItemShape.Shape.Rectangle)
    rect.setCornerRadius(QgsLayoutMeasurement(3, mm))
    rect.setSymbol(QgsFillSymbol.createSimple({"color": "255,230,200,255", "outline_color": "200,100,0,255", "outline_width": "0.8", "outline_width_unit": "MM"}))
    lay.addLayoutItem(rect)
    rect.attemptMove(QgsLayoutPoint(650, 100, pt))
    rect.attemptResize(QgsLayoutSize(150, 70, pt))
    ell = QgsLayoutItemShape(lay)
    ell.setShapeType(QgsLayoutItemShape.Shape.Ellipse)
    ell.setSymbol(QgsFillSymbol.createSimple({"color": "120,200,120,255", "outline_color": "0,90,0,255", "outline_width": "0.4"}))
    lay.addLayoutItem(ell)
    ell.attemptMove(QgsLayoutPoint(225, 140, mm))
    ell.attemptResize(QgsLayoutSize(40, 25, mm))
    ell.setItemOpacity(0.5)
    tri = QgsLayoutItemPolygon(QPolygonF([QPointF(240, 175), QPointF(280, 175), QPointF(260, 200)]), lay)
    tri.setSymbol(QgsFillSymbol.createSimple({"color": "200,200,255,255", "outline_color": "0,0,160,255", "outline_width": "0.5"}))
    lay.addLayoutItem(tri)
    line = QgsLayoutItemPolyline(QPolygonF([QPointF(10, 182), QPointF(120, 182), QPointF(140, 195)]), lay)
    line.setSymbol(QgsLineSymbol.createSimple({"line_color": "200,0,0,255", "line_width": "1.2", "line_style": "dash"}))
    lay.addLayoutItem(line)
    hidden = label(lay, "Hidden", 150, 190, 30, 8)
    hidden.setVisibility(False)
    kept_out = label(lay, "Not exported", 185, 190, 30, 8)
    kept_out.setExcludeFromExports(True)
    a = label(lay, "Grouped A", 230, 20, 40, 8)
    b = label(lay, "Grouped B", 230, 30, 40, 8)
    group = QgsLayoutItemGroup(lay)
    group.addItem(a)
    group.addItem(b)
    lay.addLayoutItem(group)
    label(lay, "Second page", 10, 220, 100, 12, size=16)
    p.layoutManager().addLayout(lay)

    letter = QgsPrintLayout(p)
    letter.initializeDefaults()
    letter.setName("Sheet Letter")
    letter.pageCollection().page(0).setPageSize("Letter", QgsLayoutItemPage.Orientation.Portrait)
    lm = QgsLayoutItemMap(letter)
    letter.addLayoutItem(lm)
    lm.attemptMove(QgsLayoutPoint(0.5, 1.2, inch))
    lm.attemptResize(QgsLayoutSize(7.5, 6, inch))
    lm.setExtent(QgsRectangle(2696300, 1261000, 2698100, 1262440))
    label(letter, "Letter sheet", 0.5, 0.4, 7.5, 0.6, unit=inch, size=18, halign=Qt.AlignmentFlag.AlignHCenter)
    p.layoutManager().addLayout(letter)
    save_project(p, "layout-sheets")
    os.makedirs(os.path.join(OUT, "renders"), exist_ok=True)
    for l in (lay, letter):
        settings = QgsLayoutExporter.ImageExportSettings()
        settings.dpi = 96
        QgsLayoutExporter(l).exportToImage(os.path.join(OUT, "renders", l.name().replace(" ", "-") + ".png"), settings)



# The annotation layer with each item type.
def annotations():
    p = new_project()
    al = QgsAnnotationLayer("annotations", QgsAnnotationLayer.LayerOptions(p.transformContext()))
    al.addItem(QgsAnnotationPointTextItem("point text", QgsPointXY(2697000, 1261800)))
    al.addItem(QgsAnnotationMarkerItem(QgsPoint(2697100, 1261800)))
    al.addItem(QgsAnnotationLineItem(QgsLineString([QgsPoint(2697000, 1261700), QgsPoint(2697200, 1261750)])))
    poly = QgsPolygon(QgsLineString([QgsPoint(2697000, 1261500), QgsPoint(2697100, 1261500), QgsPoint(2697100, 1261600), QgsPoint(2697000, 1261500)]))
    al.addItem(QgsAnnotationPolygonItem(poly))
    al.addItem(QgsAnnotationLineTextItem("along a line", QgsLineString([QgsPoint(2697000, 1261400), QgsPoint(2697300, 1261450)])))
    al.addItem(QgsAnnotationRectangleTextItem("rect text", QgsRectangle(2697300, 1261300, 2697500, 1261400)))
    al.addItem(QgsAnnotationPictureItem(Qgis.PictureFormat.SVG, "", QgsRectangle(2697500, 1261300, 2697600, 1261400)))
    p.addMapLayer(al)
    p.mainAnnotationLayer().addItem(QgsAnnotationPointTextItem("main layer text", QgsPointXY(2697050, 1261850)))
    save_project(p, "annotations-every-item")


attempt("annotations", annotations)


# Annotations with their settings: styled marks, lines and polygons (one with a hole), text
# aligned, turned, in millimetres, as HTML, with a buffer; rectangle text with a background and a
# frame, of a fixed size; a picture file and an SVG; text along a line; one switched off, one sized
# at a reference scale; drawn in an order of their own (z index). The layer has its own
# coordinate system (the project's is the same).
def annotations_styled():
    from qgis.core import QgsTextBufferSettings, QgsMarkerSymbol, QgsLineSymbol, QgsFillSymbol
    from qgis.PyQt.QtCore import Qt, QSizeF
    from qgis.PyQt.QtGui import QImage, QFont
    png = os.path.join(OUT, "data", "picture.png")
    img = QImage(40, 20, QImage.Format.Format_RGB32)
    img.fill(QColor(200, 30, 30))
    img.save(png)
    p = new_project()
    al = QgsAnnotationLayer("styled annotations", QgsAnnotationLayer.LayerOptions(p.transformContext()))
    al.setCrs(CRS)

    def fmt(size=12, unit=Qgis.RenderUnit.Points, color=QColor(0, 0, 0), bold=False, italic=False, buffer=False):
        f = QgsTextFormat()
        font = QFont("DejaVu Sans")
        font.setBold(bold)
        font.setItalic(italic)
        f.setFont(font)
        f.setSize(size)
        f.setSizeUnit(unit)
        f.setColor(color)
        if buffer:
            b = QgsTextBufferSettings()
            b.setEnabled(True)
            b.setSize(1)
            b.setColor(QColor(255, 255, 0))
            f.setBuffer(b)
        return f

    def add(item, z=0):
        item.setZIndex(z)
        al.addItem(item)
        return item

    t = add(QgsAnnotationPointTextItem("right, bold, red", QgsPointXY(2697000, 1261800)), 5)
    t.setFormat(fmt(14, color=QColor(200, 0, 0), bold=True, buffer=True))
    t.setAlignment(Qt.AlignmentFlag.AlignRight)
    t = add(QgsAnnotationPointTextItem("turned, italic", QgsPointXY(2697000, 1261750)))
    t.setFormat(fmt(4, Qgis.RenderUnit.Millimeters, italic=True))
    t.setAngle(30)
    t = add(QgsAnnotationPointTextItem("<b>html</b> text", QgsPointXY(2697000, 1261700)))
    f = fmt()
    f.setAllowHtmlFormatting(True)
    t.setFormat(f)
    t = add(QgsAnnotationPointTextItem("switched off", QgsPointXY(2697000, 1261650)))
    t.setEnabled(False)
    t = add(QgsAnnotationPointTextItem("at a reference scale", QgsPointXY(2697000, 1261600)))
    t.setUseSymbologyReferenceScale(True)
    t.setSymbologyReferenceScale(5000)
    m = add(QgsAnnotationMarkerItem(QgsPoint(2697100, 1261800)), 2)
    m.setSymbol(QgsMarkerSymbol.createSimple({"name": "square", "color": "255,0,0,255", "outline_color": "0,0,128,255", "outline_width": "0.5", "size": "4"}))
    m = add(QgsAnnotationMarkerItem(QgsPoint(2697150, 1261800)))
    m.setSymbol(QgsMarkerSymbol.createSimple({"name": "circle", "color": "0,160,0,128", "size": "3"}))
    ln = add(QgsAnnotationLineItem(QgsLineString([QgsPoint(2697000, 1261550), QgsPoint(2697200, 1261580), QgsPoint(2697300, 1261520)])), 1)
    ln.setSymbol(QgsLineSymbol.createSimple({"line_color": "0,0,255,255", "line_width": "1"}))
    ln = add(QgsAnnotationLineItem(QgsLineString([QgsPoint(2697000, 1261500), QgsPoint(2697200, 1261500)])))
    ln.setSymbol(QgsLineSymbol.createSimple({"line_color": "0,0,0,255", "line_width": "0.5", "line_style": "dash"}))
    outer = QgsLineString([QgsPoint(2697400, 1261500), QgsPoint(2697600, 1261500), QgsPoint(2697600, 1261700), QgsPoint(2697400, 1261700), QgsPoint(2697400, 1261500)])
    hole = QgsLineString([QgsPoint(2697450, 1261550), QgsPoint(2697550, 1261550), QgsPoint(2697550, 1261650), QgsPoint(2697450, 1261550)])
    poly = QgsPolygon(outer)
    poly.addInteriorRing(hole)
    pg = add(QgsAnnotationPolygonItem(poly), -1)
    pg.setSymbol(QgsFillSymbol.createSimple({"color": "0,200,0,100", "outline_color": "0,100,0,255", "outline_width": "0.8"}))
    r = add(QgsAnnotationRectangleTextItem("centred in a box", QgsRectangle(2697300, 1261750, 2697500, 1261850)), 3)
    r.setFormat(fmt(10))
    r.setAlignment(Qt.AlignmentFlag.AlignHCenter | Qt.AlignmentFlag.AlignVCenter)
    r.setBackgroundSymbol(QgsFillSymbol.createSimple({"color": "255,255,180,255", "outline_style": "no"}))
    r.setFrameSymbol(QgsFillSymbol.createSimple({"color": "0,0,0,0", "outline_color": "200,0,0,255", "outline_width": "0.6"}))
    r = add(QgsAnnotationRectangleTextItem("plain, top left", QgsRectangle(2697300, 1261600, 2697500, 1261700)))
    r.setFormat(fmt(10))
    r.setBackgroundEnabled(False)
    r.setFrameEnabled(False)
    r = add(QgsAnnotationRectangleTextItem("fixed size", QgsRectangle(2697300, 1261400, 2697500, 1261500)))
    r.setFormat(fmt(10))
    r.setPlacementMode(Qgis.AnnotationPlacementMode.FixedSize)
    r.setFixedSize(QSizeF(30, 10))
    r.setFixedSizeUnit(Qgis.RenderUnit.Millimeters)
    pic = add(QgsAnnotationPictureItem(Qgis.PictureFormat.Raster, png, QgsRectangle(2697700, 1261700, 2697800, 1261800)), 4)
    pic.setFrameEnabled(True)
    pic = add(QgsAnnotationPictureItem(Qgis.PictureFormat.SVG, "/usr/share/qgis/svg/arrows/Arrow_01.svg", QgsRectangle(2697700, 1261550, 2697800, 1261650)))
    lt = add(QgsAnnotationLineTextItem("along a line", QgsLineString([QgsPoint(2697000, 1261400), QgsPoint(2697300, 1261450)])))
    lt.setFormat(fmt(10))
    p.addMapLayer(al)
    t = QgsAnnotationPointTextItem("on the main layer", QgsPointXY(2697050, 1261850))
    t.setFormat(fmt(10, color=QColor(0, 0, 160)))
    p.mainAnnotationLayer().addItem(t)
    save_project(p, "annotations-styled")


attempt("annotations styled", annotations_styled)


# Groups: nested, hidden, collapsed, a layer unchecked in a shown group, and a group drawn as one
# (a group layer) with its opacity and blending.
def groups():
    p = new_project()
    pts, lines, polys, dem = layer("points"), layer("lines"), layer("polygons"), raster()
    for lyr in (pts, lines, polys, dem):
        p.addMapLayer(lyr, False)
    root = p.layerTreeRoot()
    outer = root.addGroup("Outer")
    inner = outer.addGroup("Inner")
    inner.addLayer(pts)
    outer.addLayer(lines).setItemVisibilityChecked(False)
    hidden = root.addGroup("Hidden")
    hidden.setItemVisibilityChecked(False)
    hidden.addLayer(dem)
    collapsed = root.addGroup("Drawn as one")
    collapsed.setExpanded(False)
    collapsed.addLayer(polys)
    gl = collapsed.convertToGroupLayer(QgsGroupLayer.LayerOptions(p.transformContext()))
    p.addMapLayer(gl, False)
    gl.setOpacity(0.6)
    gl.setBlendMode(QPainter.CompositionMode.CompositionMode_Multiply)
    root.addGroup("Empty")
    save_project(p, "groups-nested-hidden-collapsed-drawn-as-one")


attempt("groups", groups)


# Bookmarks (in two coordinate systems, one turned, one in a group), relations (on one pair of
# fields, a composition, on two pairs, polymorphic) and time settings (a span with steps, each
# way a layer takes its time).
def bookmarks_relations_time():
    p = new_project()
    # In UTC, so the file is the same wherever it is written.
    UTC = __import__("qgis.PyQt.QtCore", fromlist=["Qt"]).Qt.TimeSpec.UTC
    pts, lines, polys = layer("points"), layer("lines"), layer("polygons")
    for lyr in (pts, lines, polys):
        p.addMapLayer(lyr)
    bm = p.bookmarkManager()
    old = QgsBookmark()
    old.setId("old-town")
    old.setName("Old town")
    old.setGroup("Places")
    old.setExtent(QgsReferencedRectangle(QgsRectangle(2696400, 1261250, 2698200, 1262350), CRS))
    old.setRotation(30)
    bm.addBookmark(old)
    wide = QgsBookmark()
    wide.setId("region")
    wide.setName("Region")
    wide.setExtent(QgsReferencedRectangle(QgsRectangle(8.6, 47.4, 8.9, 47.6), QgsCoordinateReferenceSystem("EPSG:4326")))
    bm.addBookmark(wide)
    rm = p.relationManager()
    for rid, name, strength, pairs in [
        ("lines_points", "lines to points", Qgis.RelationshipStrength.Association, [("id", "id")]),
        ("polygons_points", "polygons of points", Qgis.RelationshipStrength.Composition, [("id", "id")]),
        ("lines_points_kind", "lines to points by kind", Qgis.RelationshipStrength.Association, [("id", "id"), ("kind", "kind")]),
    ]:
        rel = QgsRelation()
        rel.setId(rid)
        rel.setName(name)
        rel.setReferencingLayer(lines.id() if rid.startswith("lines") else polys.id())
        rel.setReferencedLayer(pts.id())
        for referencing, referenced in pairs:
            rel.addFieldPair(referencing, referenced)
        rel.setStrength(strength)
        rm.addRelation(rel)
    poly = QgsPolymorphicRelation()
    poly.setId("by_layer")
    poly.setName("by layer")
    poly.setReferencingLayer(polys.id())
    poly.addFieldPair("id", "id")
    poly.setReferencedLayerField("name")
    poly.setReferencedLayerExpression("@layer_name")
    poly.setReferencedLayerIds([pts.id(), lines.id()])
    rm.addPolymorphicRelation(poly)
    ts = p.timeSettings()
    ts.setTemporalRange(QgsDateTimeRange(QDateTime(QDate(2024, 1, 1), QTime(0, 0), UTC), QDateTime(QDate(2024, 12, 31), QTime(0, 0), UTC)))
    ts.setTimeStep(1)
    ts.setTimeStepUnit(Qgis.TemporalUnit.Months)
    ts.setIsTemporalRangeCumulative(True)
    ts.setFramesPerSecond(2)
    tp = pts.temporalProperties()
    tp.setIsActive(True)
    tp.setMode(Qgis.VectorTemporalMode.FeatureDateTimeInstantFromField)
    tp.setStartField("day")
    tp.setAccumulateFeatures(True)
    tl = lines.temporalProperties()
    tl.setIsActive(True)
    tl.setMode(Qgis.VectorTemporalMode.FeatureDateTimeStartAndDurationFromFields)
    tl.setStartField("day")
    tl.setDurationField("value")
    tl.setDurationUnits(Qgis.TemporalUnit.Days)
    tg = polys.temporalProperties()
    tg.setIsActive(True)
    tg.setMode(Qgis.VectorTemporalMode.FixedTemporalRange)
    tg.setFixedTemporalRange(QgsDateTimeRange(QDateTime(QDate(2024, 3, 1), QTime(0, 0), UTC), QDateTime(QDate(2024, 6, 1), QTime(0, 0), UTC)))
    save_project(p, "bookmarks-relations-time")


attempt("bookmarks relations time", bookmarks_relations_time)


# Every style above as one project, each on its own layer: a single file covering them all.
def all_styles():
    p = new_project()
    qml_dir = os.path.join(OUT, "qml")
    for f in sorted(os.listdir(qml_dir)):
        name = f[:-4]
        if name.startswith("raster-"):
            lyr = raster()
        elif "marker" in name or name.startswith(("renderer-", "label-", "datadefined")) and "polygon" not in name and "line" not in name:
            lyr = layer("points")
        elif "-line-" in name or "placement-Line" in name or "placement-Curved" in name or "line-repeat" in name or "symbol-details" in name:
            lyr = layer("lines")
        else:
            lyr = layer("polygons")
        msg, ok = lyr.loadNamedStyle(os.path.join(qml_dir, f))
        lyr.setName(name)
        p.addMapLayer(lyr)
    save_project(p, "all-styles")
    with zipfile_qgz(p):
        pass


class zipfile_qgz:
    """Also writes the all-styles project as a .qgz."""
    def __init__(self, p):
        self.p = p

    def __enter__(self):
        return self

    def __exit__(self, *a):
        if not self.p.write(os.path.join(OUT, "qgs", "all-styles.qgz")):
            raise RuntimeError(self.p.error())
        return False


# (After the annotations, which write `picture.png`.)
attempt("layout sheets", layout_sheets)


# A sheet with the surrounds tied to a map (piece 12b): scale bars in the styles RustGIS draws
# (fitted to their box) and a numeric one, a north arrow following the map, and an overview map
# outlining the main map's extent. QGIS's own export is written to `renders/` for comparing.
def layout_surrounds():
    from qgis.core import QgsLayoutItemPage, QgsLayoutItemScaleBar, QgsLayoutItemMapOverview, QgsLayoutExporter, QgsFillSymbol, QgsTextFormat
    from qgis.PyQt.QtGui import QFont
    mm = Qgis.LayoutUnit.Millimeters
    p = new_project()
    p.relationManager().setPolymorphicRelations([])
    p.setTitle("Surrounds")
    pts, polys = layer("points"), layer("polygons")
    p.addMapLayers([pts, polys])
    lay = QgsPrintLayout(p)
    lay.initializeDefaults()
    lay.setName("Surrounds")
    lay.pageCollection().page(0).setPageSize("A4", QgsLayoutItemPage.Orientation.Landscape)
    m = QgsLayoutItemMap(lay)
    lay.addLayoutItem(m)
    m.attemptMove(QgsLayoutPoint(10, 10, mm))
    m.attemptResize(QgsLayoutSize(180, 130, mm))
    m.setExtent(QgsRectangle(2696300, 1261200, 2698000, 1262475))
    m.setFrameEnabled(True)
    ov = QgsLayoutItemMap(lay)
    lay.addLayoutItem(ov)
    ov.attemptMove(QgsLayoutPoint(200, 10, mm))
    ov.attemptResize(QgsLayoutSize(85, 65, mm))
    ov.setExtent(QgsRectangle(2694000, 1259500, 2700000, 1264000))
    ov.setFrameEnabled(True)
    o = QgsLayoutItemMapOverview("Overview", ov)
    ov.overviews().addOverview(o)
    o.setLinkedMap(m)
    o.setFrameSymbol(QgsFillSymbol.createSimple({"style": "no", "outline_color": "200,0,0,255", "outline_width": "0.6"}))
    fmt = QgsTextFormat()
    fmt.setFont(QFont("DejaVu Sans"))
    fmt.setSize(9)
    for i, style in enumerate(["Single Box", "Line Ticks Up", "stepped"]):
        sb = QgsLayoutItemScaleBar(lay)
        lay.addLayoutItem(sb)
        sb.setLinkedMap(m)
        sb.setStyle(style)
        sb.setTextFormat(fmt)
        sb.setUnits(Qgis.DistanceUnit.Meters)
        sb.setUnitLabel("m")
        sb.setNumberOfSegments(4)
        sb.setNumberOfSegmentsLeft(0)
        sb.setSegmentSizeMode(Qgis.ScaleBarSegmentSizeMode.FitWidth)
        sb.setMinimumBarWidth(50)
        sb.setMaximumBarWidth(60)
        sb.attemptMove(QgsLayoutPoint(10 + i * 80, 150, mm))
        sb.attemptResize(QgsLayoutSize(60, 15, mm))
    num = QgsLayoutItemScaleBar(lay)
    lay.addLayoutItem(num)
    num.setLinkedMap(m)
    num.setStyle("Numeric")
    num.setTextFormat(fmt)
    num.attemptMove(QgsLayoutPoint(10, 175, mm))
    num.attemptResize(QgsLayoutSize(60, 10, mm))
    na = QgsLayoutItemPicture(lay)
    lay.addLayoutItem(na)
    na.setLinkedMap(m)
    na.setNorthMode(QgsLayoutItemPicture.NorthMode.GridNorth)
    na.setPicturePath(":/images/north_arrows/layout_default_north_arrow.svg")
    na.attemptMove(QgsLayoutPoint(230, 90, mm))
    na.attemptResize(QgsLayoutSize(20, 25, mm))
    p.layoutManager().addLayout(lay)
    save_project(p, "layout-surrounds")
    os.makedirs(os.path.join(OUT, "renders"), exist_ok=True)
    settings = QgsLayoutExporter.ImageExportSettings()
    settings.dpi = 96
    QgsLayoutExporter(lay).exportToImage(os.path.join(OUT, "renders", "Surrounds.png"), settings)


attempt("layout surrounds", layout_surrounds)


# A sheet with legends (piece 12b): one listing the project's layers, one with its own list (a
# layer renamed, another left out, in two columns), and one filtered by its map. QGIS sizes a
# legend as it draws it, so the sheet is exported (to `renders/`) before it is saved.
def layout_legends():
    from qgis.core import QgsLayoutItemPage, QgsLayoutItemLegend, QgsLayoutExporter, QgsMarkerSymbol
    mm = Qgis.LayoutUnit.Millimeters
    p = new_project()
    p.relationManager().setPolymorphicRelations([])
    p.setTitle("Legends")
    pts, polys, lines = layer("points"), layer("polygons"), layer("lines")
    # The points in two classes, as a legend lists them.
    cats = [QgsRendererCategory(v, QgsMarkerSymbol.createSimple({"color": c, "size": "3"}), v.upper()) for v, c in (("a", "200,40,40,255"), ("b", "40,40,200,255"))]
    pts.setRenderer(QgsCategorizedSymbolRenderer("kind", cats))
    p.addMapLayers([pts, lines, polys])
    lay = QgsPrintLayout(p)
    lay.initializeDefaults()
    lay.setName("Legends")
    lay.pageCollection().page(0).setPageSize("A4", QgsLayoutItemPage.Orientation.Landscape)
    m = QgsLayoutItemMap(lay)
    lay.addLayoutItem(m)
    m.attemptMove(QgsLayoutPoint(10, 10, mm))
    m.attemptResize(QgsLayoutSize(150, 120, mm))
    m.setExtent(QgsRectangle(2696300, 1261200, 2698000, 1262475))
    m.setFrameEnabled(True)
    legends = []
    auto = QgsLayoutItemLegend(lay)
    lay.addLayoutItem(auto)
    auto.setLinkedMap(m)
    auto.setTitle("All layers")
    auto.attemptMove(QgsLayoutPoint(170, 10, mm))
    legends.append(auto)
    own = QgsLayoutItemLegend(lay)
    lay.addLayoutItem(own)
    own.setLinkedMap(m)
    own.setTitle("Own list")
    own.setAutoUpdateModel(False)
    root = own.model().rootGroup()
    root.findLayer(lines.id()).setCustomProperty("legend/title-label", "Paths")
    root.removeLayer(polys)
    own.setColumnCount(2)
    own.attemptMove(QgsLayoutPoint(170, 90, mm))
    legends.append(own)
    filt = QgsLayoutItemLegend(lay)
    lay.addLayoutItem(filt)
    filt.setLinkedMap(m)
    filt.setTitle("On the map")
    filt.setLegendFilterByMapEnabled(True)
    filt.attemptMove(QgsLayoutPoint(10, 140, mm))
    legends.append(filt)
    p.layoutManager().addLayout(lay)
    os.makedirs(os.path.join(OUT, "renders"), exist_ok=True)
    settings = QgsLayoutExporter.ImageExportSettings()
    settings.dpi = 96
    QgsLayoutExporter(lay).exportToImage(os.path.join(OUT, "renders", "Legends.png"), settings)
    for l in legends:
        l.adjustBoxSize()
    save_project(p, "layout-legends")


attempt("layout legends", layout_legends)


# A sheet with map grids (piece 12b): a measured grid in the map's own system, with ticks inside
# and annotations inside the map (as RustGIS draws a grid), and a second grid on the same map,
# which a RustGIS frame doesn't draw; and a graticule of crosses in degrees, minutes and seconds,
# with a zebra frame and annotations outside, said as drawn differently.
def layout_grids():
    from qgis.core import QgsLayoutItemPage, QgsLayoutItemMapGrid, QgsLayoutExporter, QgsTextFormat
    from qgis.PyQt.QtGui import QFont
    mm = Qgis.LayoutUnit.Millimeters
    G = QgsLayoutItemMapGrid
    p = new_project()
    p.relationManager().setPolymorphicRelations([])
    p.setTitle("Grids")
    pts, polys = layer("points"), layer("polygons")
    p.addMapLayers([pts, polys])
    lay = QgsPrintLayout(p)
    lay.initializeDefaults()
    lay.setName("Grids")
    lay.pageCollection().page(0).setPageSize("A4", QgsLayoutItemPage.Orientation.Landscape)
    fmt = QgsTextFormat()
    fmt.setFont(QFont("DejaVu Sans"))
    fmt.setSize(8)

    def map_at(x, w):
        m = QgsLayoutItemMap(lay)
        lay.addLayoutItem(m)
        m.attemptMove(QgsLayoutPoint(x, 20, mm))
        m.attemptResize(QgsLayoutSize(w, 120, mm))
        m.setExtent(QgsRectangle(2696300, 1261200, 2698000, 1262475))
        m.setFrameEnabled(True)
        return m

    m = map_at(10, 120)
    g = G("Measured", m)
    m.grids().addGrid(g)
    g.setIntervalX(500)
    g.setIntervalY(500)
    g.setFrameStyle(G.FrameStyle.InteriorTicks)
    g.setFrameWidth(2)
    g.setAnnotationEnabled(True)
    g.setAnnotationPrecision(0)
    g.setAnnotationTextFormat(fmt)
    for side in (G.BorderSide.Left, G.BorderSide.Right, G.BorderSide.Top, G.BorderSide.Bottom):
        g.setAnnotationPosition(G.AnnotationPosition.InsideMapFrame, side)
    second = G("Second", m)
    m.grids().addGrid(second)
    second.setIntervalX(100)
    second.setIntervalY(100)
    off = G("Off", m)
    m.grids().addGrid(off)
    off.setEnabled(False)
    n = map_at(160, 105)
    d = G("Degrees", n)
    n.grids().addGrid(d)
    d.setCrs(QgsCoordinateReferenceSystem("EPSG:4326"))
    d.setStyle(G.GridStyle.Cross)
    d.setIntervalX(0.005)
    d.setIntervalY(0.005)
    d.setFrameStyle(G.FrameStyle.Zebra)
    d.setAnnotationEnabled(True)
    d.setAnnotationFormat(G.AnnotationFormat.DegreeMinuteSecond)
    d.setAnnotationTextFormat(fmt)
    p.layoutManager().addLayout(lay)
    save_project(p, "layout-grids")
    os.makedirs(os.path.join(OUT, "renders"), exist_ok=True)
    settings = QgsLayoutExporter.ImageExportSettings()
    settings.dpi = 96
    QgsLayoutExporter(lay).exportToImage(os.path.join(OUT, "renders", "Grids.png"), settings)


attempt("layout grids", layout_grids)


# Print layouts' attribute tables (piece 12c): a table of the points as QGIS makes one (every
# field, the GeoPackage's fid among them); one of a heading of its own, an expression column, the
# five largest values first and a second frame; and one on a page without a map.
def layout_tables():
    from qgis.core import QgsLayoutItemPage, QgsLayoutExporter, QgsLayoutTableColumn, QgsLayoutMultiFrame
    from qgis.PyQt.QtGui import QFont
    from qgis.PyQt.QtCore import Qt
    mm = Qgis.LayoutUnit.Millimeters
    p = new_project()
    p.relationManager().setPolymorphicRelations([])
    p.setTitle("Tables")
    pts, polys = layer("points"), layer("polygons")
    p.addMapLayers([pts, polys])
    lay = QgsPrintLayout(p)
    lay.initializeDefaults()
    lay.setName("Tables")
    lay.pageCollection().page(0).setPageSize("A4", QgsLayoutItemPage.Orientation.Landscape)
    page = QgsLayoutItemPage(lay)
    page.setPageSize("A4", QgsLayoutItemPage.Orientation.Landscape)
    lay.pageCollection().addPage(page)
    m = QgsLayoutItemMap(lay)
    lay.addLayoutItem(m)
    m.attemptMove(QgsLayoutPoint(10, 10, mm))
    m.attemptResize(QgsLayoutSize(120, 90, mm))
    m.setExtent(QgsRectangle(2696300, 1261200, 2698000, 1262475))
    m.setFrameEnabled(True)
    fmt = QgsTextFormat()
    fmt.setFont(QFont("DejaVu Sans"))
    fmt.setSize(8)

    def table(x, y, w, h, page=0):
        t = QgsLayoutItemAttributeTable.create(lay)
        t.setVectorLayer(pts)
        t.setHeaderTextFormat(fmt)
        t.setContentTextFormat(fmt)
        lay.addMultiFrame(t)
        f = QgsLayoutFrame(lay, t)
        f.attemptMove(QgsLayoutPoint(x, y, mm), page=page)
        f.attemptResize(QgsLayoutSize(w, h, mm))
        t.addFrame(f)
        return t

    table(140, 10, 145, 90).refresh()
    t = table(10, 110, 100, 30)
    name = QgsLayoutTableColumn("Place")
    name.setAttribute("name")
    value = QgsLayoutTableColumn("value")
    value.setAttribute("value")
    twice = QgsLayoutTableColumn("Twice")
    twice.setAttribute('"value" * 2')
    t.setColumns([name, value, twice])
    by = QgsLayoutTableColumn()
    by.setAttribute("value")
    by.setSortOrder(Qt.SortOrder.DescendingOrder)
    t.setSortColumns([by])
    t.setMaximumNumberOfFeatures(5)
    f2 = QgsLayoutFrame(lay, t)
    f2.attemptMove(QgsLayoutPoint(120, 110, mm))
    f2.attemptResize(QgsLayoutSize(100, 30, mm))
    t.addFrame(f2)
    t.refresh()
    table(10, 10, 145, 90, page=1).refresh()
    p.layoutManager().addLayout(lay)
    save_project(p, "layout-tables")
    os.makedirs(os.path.join(OUT, "renders"), exist_ok=True)
    settings = QgsLayoutExporter.ImageExportSettings()
    settings.dpi = 96
    QgsLayoutExporter(lay).exportToImage(os.path.join(OUT, "renders", "Tables.png"), settings)


attempt("layout tables", layout_tables)


# A layout's atlas (piece 12c of #882, second part): the polygons as its coverage layer, its pages
# named by their "name", a map following it at its margin and an overview map that doesn't, and a
# label printing the page's name, its number and how many pages there are.
def layout_atlas():
    from qgis.core import QgsLayoutItemPage, QgsLayoutExporter
    mm = Qgis.LayoutUnit.Millimeters
    p = new_project()
    p.setTitle("Atlas")
    pts, polys = layer("points"), layer("polygons")
    p.addMapLayers([pts, polys])
    lay = QgsPrintLayout(p)
    lay.initializeDefaults()
    lay.setName("Atlas")
    lay.pageCollection().page(0).setPageSize("A4", QgsLayoutItemPage.Orientation.Landscape)
    m = QgsLayoutItemMap(lay)
    lay.addLayoutItem(m)
    m.attemptMove(QgsLayoutPoint(10, 20, mm))
    m.attemptResize(QgsLayoutSize(180, 150, mm))
    m.setExtent(QgsRectangle(2696300, 1261200, 2698000, 1262475))
    m.setFrameEnabled(True)
    m.setAtlasDriven(True)
    m.setAtlasMargin(0.25)
    m.setAtlasScalingMode(QgsLayoutItemMap.AtlasScalingMode.Auto)
    o = QgsLayoutItemMap(lay)
    lay.addLayoutItem(o)
    o.attemptMove(QgsLayoutPoint(200, 20, mm))
    o.attemptResize(QgsLayoutSize(87, 70, mm))
    o.setExtent(QgsRectangle(2696300, 1261200, 2698000, 1262475))
    o.setFrameEnabled(True)
    title = QgsLayoutItemLabel(lay)
    lay.addLayoutItem(title)
    title.setText("[% @atlas_pagename %], page [% @atlas_featurenumber %] of [% @atlas_totalfeatures %]")
    title.attemptMove(QgsLayoutPoint(10, 5, mm))
    title.attemptResize(QgsLayoutSize(180, 10, mm))
    atlas = lay.atlas()
    atlas.setCoverageLayer(polys)
    atlas.setPageNameExpression('"name"')
    atlas.setEnabled(True)
    p.layoutManager().addLayout(lay)
    save_project(p, "layout-atlas")
    os.makedirs(os.path.join(OUT, "renders"), exist_ok=True)
    settings = QgsLayoutExporter.ImageExportSettings()
    settings.dpi = 96
    atlas.beginRender()
    atlas.seekTo(0)
    QgsLayoutExporter(lay).exportToImage(os.path.join(OUT, "renders", "Atlas.png"), settings)
    atlas.endRender()


attempt("layout atlas", layout_atlas)
attempt("all styles project", all_styles)


# The inventory: the types this QGIS can write.
def inventory():
    from qgis.core import QgsProviderRegistry
    lines = [f"QGIS {Qgis.version()}"]
    for t in (Qgis.SymbolType.Marker, Qgis.SymbolType.Line, Qgis.SymbolType.Fill):
        lines.append(f"{t.name} symbol layers: {', '.join(sorted(reg.symbolLayersForType(t)))}")
    lines.append("renderers: " + ", ".join(sorted(QgsApplication.rendererRegistry().renderersList())))
    lines.append("raster renderers: singlebandgray, singlebandpseudocolor, multibandcolor, paletted, hillshade, contour, singlecolor")
    lines.append("providers: " + ", ".join(sorted(QgsProviderRegistry.instance().providerList())))
    lines.append("label placements: " + ", ".join(p.name for p in Qgis.LabelPlacement))
    lines.append("callouts: " + ", ".join(QgsApplication.calloutRegistry().calloutTypes()))
    lines.append("annotation items: " + ", ".join(QgsApplication.annotationItemRegistry().itemTypes().keys()))
    lines.append("layout items: " + ", ".join(QgsApplication.layoutItemRegistry().itemTypes().values()))
    lines.append("paint effects: " + ", ".join(sorted(QgsApplication.paintEffectRegistry().effects())))
    with open(os.path.join(OUT, "types.txt"), "w") as fh:
        fh.write("\n".join(lines) + "\n")


attempt("inventory", inventory)

with open(os.path.join(OUT, "log.txt"), "w") as fh:
    fh.write("\n".join(LOG) + "\n")

# Before exiting: QGIS may crash on exit.
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import scrub  # noqa: E402 - beside this script

scrub.scrub(OUT)
app.exitQgis()
