//! WGS 84 to and from UTM: the embedding files are laid out in UTM metres, the search area and the
//! results are longitude and latitude.
//!
//! Krüger's series to the fourth order in the third flattening, which is within a millimetre across a
//! zone and well past its edges (checked against PROJ in `tests/utm.rs`).

/// Semi-major axis, metres.
const A: f64 = 6_378_137.0;
const F: f64 = 1.0 / 298.257_223_563;
const K0: f64 = 0.9996;
const N: f64 = F / (2.0 - F);
const FALSE_EASTING: f64 = 500_000.0;
const FALSE_NORTHING_SOUTH: f64 = 10_000_000.0;

const N2: f64 = N * N;
const N3: f64 = N2 * N;
const N4: f64 = N3 * N;
/// The rectifying radius times the scale on the central meridian.
const RADIUS: f64 = K0 * A / (1.0 + N) * (1.0 + N2 / 4.0 + N4 / 64.0);
const ALPHA: [f64; 4] = [
    N / 2.0 - 2.0 * N2 / 3.0 + 5.0 * N3 / 16.0 + 41.0 * N4 / 180.0,
    13.0 * N2 / 48.0 - 3.0 * N3 / 5.0 + 557.0 * N4 / 1440.0,
    61.0 * N3 / 240.0 - 103.0 * N4 / 140.0,
    49561.0 * N4 / 161_280.0,
];
const BETA: [f64; 4] = [
    N / 2.0 - 2.0 * N2 / 3.0 + 37.0 * N3 / 96.0 - N4 / 360.0,
    N2 / 48.0 + N3 / 15.0 - 437.0 * N4 / 1440.0,
    17.0 * N3 / 480.0 - 37.0 * N4 / 840.0,
    4397.0 * N4 / 161_280.0,
];

/// A UTM zone and hemisphere.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Utm {
    /// 1 to 60.
    pub zone: u8,
    pub south: bool,
}

impl Utm {
    /// The zone of an EPSG code such as `EPSG:32634`; None for anything but WGS 84 / UTM.
    pub fn from_epsg(crs: &str) -> Option<Self> {
        let code: u16 = crs.strip_prefix("EPSG:")?.parse().ok()?;
        let (south, zone) = match code {
            32601..=32660 => (false, code - 32600),
            32701..=32760 => (true, code - 32700),
            _ => return None,
        };
        Some(Self { zone: u8::try_from(zone).ok()?, south })
    }

    /// Longitude of the zone's central meridian.
    fn meridian(self) -> f64 {
        f64::from(self.zone) * 6.0 - 183.0
    }

    /// Easting and northing of a place, metres.
    pub fn forward(self, lon: f64, lat: f64) -> (f64, f64) {
        let e = (F * (2.0 - F)).sqrt();
        let d = ((lon - self.meridian() + 540.0).rem_euclid(360.0) - 180.0).to_radians();
        let s = lat.to_radians().sin();
        let t = (s.atanh() - e * (e * s).atanh()).sinh();
        let xi = t.atan2(d.cos());
        let eta = (d.sin() / t.hypot(d.cos())).asinh();
        let (mut x, mut y) = (eta, xi);
        for (j, a) in (1_u8..).zip(ALPHA) {
            let k = 2.0 * f64::from(j);
            y += a * (k * xi).sin() * (k * eta).cosh();
            x += a * (k * xi).cos() * (k * eta).sinh();
        }
        let north = if self.south { FALSE_NORTHING_SOUTH } else { 0.0 };
        (FALSE_EASTING + RADIUS * x, north + RADIUS * y)
    }

    /// Longitude (-180 to 180) and latitude of a point in the zone's metres.
    pub fn inverse(self, easting: f64, northing: f64) -> (f64, f64) {
        let e2 = F * (2.0 - F);
        let e = e2.sqrt();
        let north = if self.south { FALSE_NORTHING_SOUTH } else { 0.0 };
        let y = (northing - north) / RADIUS;
        let x = (easting - FALSE_EASTING) / RADIUS;
        let (mut xi, mut eta) = (y, x);
        for (j, b) in (1_u8..).zip(BETA) {
            let k = 2.0 * f64::from(j);
            xi -= b * (k * y).sin() * (k * x).cosh();
            eta -= b * (k * y).cos() * (k * x).sinh();
        }
        // The conformal latitude's tangent, then the geodetic one by Newton's method.
        let target = xi.sin() / eta.sinh().hypot(xi.cos());
        let mut tau = target;
        for _ in 0..4 {
            let sigma = (e * (e * tau / tau.hypot(1.0)).atanh()).sinh();
            let conformal = tau * sigma.hypot(1.0) - sigma * tau.hypot(1.0);
            tau += (target - conformal) / conformal.hypot(1.0) * (1.0 + (1.0 - e2) * tau * tau)
                / ((1.0 - e2) * tau.hypot(1.0));
        }
        let lon = self.meridian() + eta.sinh().atan2(xi.cos()).to_degrees();
        ((lon + 540.0).rem_euclid(360.0) - 180.0, tau.atan().to_degrees())
    }
}
