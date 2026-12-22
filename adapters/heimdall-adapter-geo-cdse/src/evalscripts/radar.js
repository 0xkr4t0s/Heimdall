//VERSION=3
// Sentinel-1 with both polarisations, in decibels: red is __CO__, green is __CROSS__, blue their
// difference. Buildings and ships are bright, open water is dark.
function setup() {
  return { input: ["__CO__", "__CROSS__", "dataMask"], output: { bands: 4 } };
}
function decibels(v) {
  return (10 * Math.log(Math.max(v, 1e-6))) / Math.LN10;
}
function stretch(v, low, high) {
  return Math.max(0, Math.min(1, (v - low) / (high - low)));
}
function evaluatePixel(s) {
  const co = decibels(s.__CO__);
  const cross = decibels(s.__CROSS__);
  return [stretch(co, -20, 0), stretch(cross, -26, -5), stretch(co - cross, 0, 15), s.dataMask];
}
