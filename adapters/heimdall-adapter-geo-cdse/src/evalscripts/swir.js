//VERSION=3
// Sentinel-2 short-wave infrared, near infrared, red: fires and burnt ground stand out, thin smoke
// and haze disappear.
function setup() {
  return { input: ["B12", "B8A", "B04", "dataMask"], output: { bands: 4 } };
}
function evaluatePixel(s) {
  return [2.5 * s.B12, 2.5 * s.B8A, 2.5 * s.B04, s.dataMask];
}
