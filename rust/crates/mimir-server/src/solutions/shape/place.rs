// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Places on Earth as people write them, and how far apart they are.

use std::f64::consts::{FRAC_PI_2, PI};

use mimir_data::gomath::{cos, sin};

use crate::plain::go_parse_float;

const EARTH_RADIUS_KM: f64 = 6371.0;

/// About how many km one degree of latitude spans.
const KM_PER_DEGREE: f64 = 111.2;

/// A place: its latitude in radians, and where it is on a sphere of radius
/// 1, for a fast distance.
#[derive(Clone, Copy, Debug)]
pub struct Place {
    pub lat: f64,
    x: f64,
    y: f64,
    z: f64,
}

impl Place {
    /// Reads a latitude and longitude in degrees. Both must be inside the
    /// Earth's range, and 0, 0 (a place left empty) is no place. Go's
    /// `place` and `setPlace`.
    pub fn read(lat: &str, lon: &str) -> Option<Place> {
        let (lat, lon) = (coordinate(lat)?, coordinate(lon)?);
        if lat.abs() > 90.0 || lon.abs() > 180.0 || (lat == 0.0 && lon == 0.0) {
            return None;
        }
        let (lat, lon) = (lat * PI / 180.0, lon * PI / 180.0);
        Some(Place {
            lat,
            x: cos(lat) * cos(lon),
            y: cos(lat) * sin(lon),
            z: sin(lat),
        })
    }
}

/// A circle on the Earth, to look for places in.
pub struct Circle {
    middle: Place,
    /// The most the squared straight line through the Earth from the middle
    /// may be: the distance d along the surface and the chord c go together
    /// as c = 2 sin(d / 2R), so comparing chords is exact.
    chord: f64,
    /// The band of latitudes it can reach, a little wider than the circle,
    /// so no one at its edge is missed; the chord decides.
    pub from: f64,
    pub to: f64,
}

impl Circle {
    pub fn new(middle: Place, km: f64) -> Circle {
        let half = km / (2.0 * EARTH_RADIUS_KM);
        let c = 2.0 * sin(if half < FRAC_PI_2 { half } else { FRAC_PI_2 });
        let reach = km / KM_PER_DEGREE * 1.01 * PI / 180.0;
        Circle {
            middle,
            chord: c * c,
            from: middle.lat - reach,
            to: middle.lat + reach,
        }
    }

    pub fn has(&self, p: &Place) -> bool {
        let m = &self.middle;
        let (dx, dy, dz) = (p.x - m.x, p.y - m.y, p.z - m.z);
        dx * dx + dy * dy + dz * dz <= self.chord
    }
}

/// Reads one coordinate in degrees as maps and spreadsheets write it:
/// -6.2088, -6,2088 (a decimal comma), 6.2088° S, 106.8456 E. It never
/// reads a comma as thousands: -6,208 is -6.208 degrees, not -6208. Go's
/// `parseCoord`.
fn coordinate(s: &str) -> Option<f64> {
    let s = s.trim();
    let side = s.chars().next_back()?.to_ascii_uppercase();
    let (s, west_or_south) = match side {
        'N' | 'E' => (&s[..s.len() - 1], false),
        'S' | 'W' => (&s[..s.len() - 1], true),
        _ => (s, false),
    };
    let s = s.trim();
    let s = s.strip_suffix('°').unwrap_or(s).trim();
    let v = if s.matches(',').count() == 1 && !s.contains('.') {
        go_parse_float(&s.replacen(',', ".", 1))?
    } else {
        go_parse_float(s)?
    };
    Some(if west_or_south && v > 0.0 { -v } else { v })
}

/// Counts places read, and those that only make sense with latitude and
/// longitude the other way round, keeping one of them. Go's `placeCount`.
#[derive(Default)]
pub struct Places {
    placed: usize,
    swapped: usize,
    lat: String,
    lon: String,
}

impl Places {
    /// Counts one; `placed` says whether it is a place as written.
    pub fn count(&mut self, placed: bool, lat: &str, lon: &str) {
        if placed {
            self.placed += 1;
        } else if swapped(lat, lon) {
            if self.swapped == 0 {
                lat.clone_into(&mut self.lat);
                lon.clone_into(&mut self.lon);
            }
            self.swapped += 1;
        }
    }

    /// Refuses columns picked the wrong way round.
    pub fn check(&self) -> Result<(), String> {
        if self.swapped <= self.placed {
            return Ok(());
        }
        Err(format!(
            "The latitude and longitude look swapped: {} places only make sense the other way round, such as {}, {}. Latitude goes from -90 to 90; pick the columns the other way round",
            self.swapped, self.lat, self.lon
        ))
    }
}

/// Whether a latitude and longitude only make sense the other way round,
/// such as 106.8, -6.2 for a place in Jakarta.
fn swapped(lat: &str, lon: &str) -> bool {
    match (coordinate(lat), coordinate(lon)) {
        (Some(lat), Some(lon)) => {
            let lat = lat.abs();
            lat > 90.0 && lat <= 180.0 && lon.abs() <= 90.0
        }
        _ => false,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn reads_coordinates_as_go_does() {
        for (s, want) in [
            ("-6.2088", -6.2088),
            ("-6,2088", -6.2088),
            ("-6,208", -6.208),
            ("106.8456", 106.8456),
            ("106,845", 106.845),
            ("6.2088° S", -6.2088),
            ("6.2088S", -6.2088),
            ("106.8456 E", 106.8456),
            ("0.5 W", -0.5),
            ("0.5 w", -0.5),
            ("51.5 N", 51.5),
            (" -6.2 ", -6.2),
            ("-6.123456789", -6.123456789),
        ] {
            assert_eq!(coordinate(s), Some(want), "{s}");
        }
        for s in ["", "abc", "1.000.000", "6,2,3", "-", "°", "é", "N", "NaN"] {
            assert_eq!(coordinate(s), None, "{s}");
        }
        for (lat, lon) in [("91", "10"), ("10", "181"), ("0", "0"), ("", "106.8")] {
            assert!(Place::read(lat, lon).is_none(), "{lat}, {lon}");
        }
    }

    /// The cases of Go's `TestGreatCircleKm`: a circle a metre wider than
    /// the distance has the place, one a metre narrower doesn't.
    #[test]
    fn circles_reach_as_far_as_they_say() {
        for (name, a, b, km) in [
            (
                "London to Paris",
                (51.5074, -0.1278),
                (48.8566, 2.3522),
                343.556,
            ),
            (
                "Monas to Bandung",
                (-6.1754, 106.8272),
                (-6.9175, 107.6191),
                120.258,
            ),
            (
                "0.018 degrees of latitude",
                (-6.1754, 106.8272),
                (-6.1574, 106.8272),
                2.0015,
            ),
            (
                "near the equator",
                (-6.1754, 106.8272),
                (-6.1754, 106.8995),
                7.9927,
            ),
            ("across the date line", (0.0, 179.9), (0.0, -179.9), 22.239),
        ] {
            let read =
                |(lat, lon): (f64, f64)| Place::read(&lat.to_string(), &lon.to_string()).unwrap();
            let (a, b) = (read(a), read(b));
            for (km, has) in [(km + 0.001, true), (km - 0.001, false)] {
                let c = Circle::new(a, km);
                assert_eq!(c.has(&b), has, "{name}, {km} km");
                assert!(!has || (c.from <= b.lat && b.lat <= c.to), "{name}");
            }
        }
    }
}
