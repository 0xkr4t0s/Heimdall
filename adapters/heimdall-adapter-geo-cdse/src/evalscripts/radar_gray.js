//VERSION=3
// Sentinel-1 __CO__ backscatter in decibels, -20 dB black to 0 dB white.
function setup() {
  return { input: ["__CO__", "dataMask"], output: { bands: 4 } };
}
function evaluatePixel(s) {
  const decibels = (10 * Math.log(Math.max(s.__CO__, 1e-6))) / Math.LN10;
  const v = Math.max(0, Math.min(1, (decibels + 20) / 20));
  return [v, v, v, s.dataMask];
}
