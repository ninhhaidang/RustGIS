# Dense LZW overview fixture

`dense-pyramid.tif` is a 33 × 31 four-band UInt16 BigTIFF with pixel-interleaved
LZW tiles and one 17 × 16 nearest-neighbour overview. It contains synthetic
values and a WGS 84 grid. Its overview has one 64 × 64 tile with padding on
both axes.

Regenerate with GDAL 3.10.3's Python bindings and NumPy. Pass the output path
as the script's argument.

```python
import sys
import numpy as np
from osgeo import gdal, osr

gdal.UseExceptions()
gdal.SetConfigOption("COMPRESS_OVERVIEW", "LZW")
gdal.SetConfigOption("GDAL_TIFF_OVR_BLOCKSIZE", "64")
dataset = gdal.GetDriverByName("GTiff").Create(
    sys.argv[1], 33, 31, 4, gdal.GDT_UInt16,
    ["BIGTIFF=YES", "TILED=YES", "BLOCKXSIZE=16", "BLOCKYSIZE=16", "COMPRESS=LZW"],
)
dataset.SetGeoTransform([10, 0.01, 0, 46, 0, -0.01])
crs = osr.SpatialReference()
crs.ImportFromEPSG(4326)
dataset.SetSpatialRef(crs)
y, x = np.indices((31, 33), dtype=np.uint16)
for band in range(1, 5):
    dataset.GetRasterBand(band).WriteArray(1000 * band + 11 * y + 3 * x)
dataset.BuildOverviews("NEAREST", [2])
dataset = None
```

GDAL's stored overview reads give band sums of 328243, 600243, 872243 and
1144243. The first pixel is (1000, 2000, 3000, 4000) and the bottom-right
pixel is (1412, 2412, 3412, 4412).
