// Esri World Imagery through ArcGIS Location Platform, with the rider's own key.
// Terms: only displayed, never stored by us or traced; the credit must stay visible.

export const ESRI_CREDIT =
  'Powered by <a href="https://www.esri.com/">Esri</a> | Esri, Maxar, Earthstar Geographics, and the GIS User Community';

/** The raster source for the satellite view, or null without a key: then nothing asks Esri. */
export function satelliteSource(key: string | null) {
  const token = key?.trim();
  if (!token) return null;
  return {
    type: "raster" as const,
    tiles: [
      `https://ibasemaps-api.arcgis.com/arcgis/rest/services/World_Imagery/MapServer/tile/{z}/{y}/{x}?token=${encodeURIComponent(token)}`,
    ],
    tileSize: 256,
    maxzoom: 19,
    attribution: ESRI_CREDIT,
  };
}
