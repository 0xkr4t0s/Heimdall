//! Looking at the case's evidence inside a session's run (AI-012): the list of its items, and a picture
//! or a part of one, enlarged when it is small. Nothing is stored: a part the model wants to keep or to
//! hand to a tool is cut with `media_crop`, which makes it evidence.
//!
//! A picture is named by its [`picture_label`], and a part of one by the label and its box in the
//! picture's own pixels, `P-1a2b3c4d[120,80,360,240]`. So the model can look closer at a part of a part
//! by naming the last view and a box in the pixels it sees there.

use heimdall_adapter_sdk::{AdapterError, RunContext, SessionTool, picture_label};
use heimdall_geoint::picture::{Picture, PixelBox};
use heimdall_imaging::{ImageLimits, ImagePart, prepare_image};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sqlx::PgConnection;

pub const LIST: &str = "evidence_list";
pub const VIEW: &str = "evidence_view";
/// Items `evidence_list` names.
const LISTED: i64 = 200;
/// The long edge a small part is enlarged to.
const ENLARGED: u32 = 1024;
const HASH: std::ops::RangeInclusive<usize> = 8..=64;

pub fn tools() -> Vec<SessionTool> {
    let side = |what: &str| json!({"type": "number", "description": what});
    vec![
        SessionTool {
            name: LIST.to_owned(),
            description: "Lists the case's evidence, newest first: the label to name each item by, its \
                          type and size, and what captured it."
                .to_owned(),
            input_schema: json!({"type": "object", "properties": {}, "required": []}),
        },
        SessionTool {
            name: VIEW.to_owned(),
            description: "Shows you a picture of the case, or a part of one from closer. Use it freely: it \
                          is immediate and leaves nothing behind. To keep a part as evidence or give it to \
                          another tool, cut it with media_crop."
                .to_owned(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "evidence": {
                        "type": "string",
                        "description": "The label of a picture, or of a part you were shown.",
                    },
                    "region": {
                        "description": "The part to show, in the pixels of the picture or part as you saw \
                                        it. Null: all of it.",
                        "anyOf": [
                            {
                                "type": "object",
                                "properties": {
                                    "left": side("Its left edge."),
                                    "top": side("Its top edge."),
                                    "right": side("Its right edge."),
                                    "bottom": side("Its bottom edge."),
                                },
                                "required": ["left", "top", "right", "bottom"],
                            },
                            {"type": "null"},
                        ],
                    },
                },
                "required": ["evidence", "region"],
            }),
        },
    ]
}

/// A picture of the conversation, or a part of one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Name {
    /// The start of the SHA-256, 8 digits or more.
    pub hash: String,
    /// Left, top, right and bottom in the picture's own pixels, upright.
    pub part: Option<[u32; 4]>,
}

impl Name {
    /// Reads a label, the label of a part, or a whole SHA-256.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let (hash, part) = match text.split_once('[') {
            Some((hash, rest)) => (hash, Some(rest.strip_suffix(']')?)),
            None => (text, None),
        };
        let digits = hash.strip_prefix("P-").unwrap_or(hash).to_ascii_lowercase();
        let whole = digits.len() == hash.len();
        if !HASH.contains(&digits.len())
            || (whole && digits.len() != 64)
            || !digits.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return None;
        }
        let part = match part {
            None => None,
            Some(part) => {
                let sides = part.split(',').map(|n| n.trim().parse().ok()).collect::<Option<Vec<u32>>>()?;
                let [left, top, right, bottom] = <[u32; 4]>::try_from(sides).ok()?;
                (left < right && top < bottom).then_some(())?;
                Some([left, top, right, bottom])
            }
        };
        Some(Self { hash: digits, part })
    }
}

/// The item of the case a name stands for, or why there is none.
pub async fn resolve(
    conn: &mut PgConnection,
    case_id: &str,
    hash: &str,
) -> Result<Result<String, String>, sqlx::Error> {
    let found = sqlx::query_scalar!(
        "SELECT sha256 FROM evidence.item
         WHERE case_id = $1 AND deleted_at IS NULL AND starts_with(sha256, $2) ORDER BY sha256 LIMIT 2",
        case_id,
        hash
    )
    .fetch_all(conn)
    .await?;
    Ok(match <[String; 1]>::try_from(found) {
        Ok([sha256]) => Ok(sha256),
        Err(found) if found.is_empty() => Err(format!("the case has no evidence P-{hash}")),
        Err(_) => {
            Err(format!("more than one item starts with {hash}; name it by the label evidence_list gives"))
        }
    })
}

/// Whether a picture shows a page from outside: words anybody can have written, which the model gets only
/// as quotes (AI-013). The files of the operator, photos and maps the `geo_*` and `media_*` tools fetched,
/// the investigation's subject, and what was cut from any of them, are pictures to look at.
pub async fn is_page(
    conn: &mut PgConnection,
    case_id: &str,
    investigation_id: &str,
    sha256: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(
        r#"WITH RECURSIVE line AS (
               SELECT sha256, derived_from_sha256, adapter FROM evidence.item
               WHERE case_id = $1 AND sha256 = $3
               UNION
               SELECT i.sha256, i.derived_from_sha256, i.adapter
               FROM line l JOIN evidence.item i ON i.case_id = $1 AND i.sha256 = l.derived_from_sha256)
           SELECT coalesce(bool_or(adapter IS NOT NULL AND NOT starts_with(adapter, 'geo_')
                                   AND NOT starts_with(adapter, 'media_')), false)
                  AND NOT coalesce(bool_or(sha256 = (
                      SELECT subject_sha256 FROM geoint.investigation WHERE id = $2)), false) AS "page!"
           FROM line"#,
        case_id,
        investigation_id,
        sha256
    )
    .fetch_one(conn)
    .await
}

/// The items of the case, for [`LIST`].
pub async fn list(conn: &mut PgConnection, case_id: &str) -> Result<String, sqlx::Error> {
    let total = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM evidence.item WHERE case_id = $1 AND deleted_at IS NULL"#,
        case_id
    )
    .fetch_one(&mut *conn)
    .await?;
    let items = sqlx::query!(
        "SELECT sha256, mime, size, origin, adapter, captured_at FROM evidence.item
         WHERE case_id = $1 AND deleted_at IS NULL ORDER BY captured_at DESC, sha256 LIMIT $2",
        case_id,
        LISTED
    )
    .fetch_all(&mut *conn)
    .await?;
    let shown: Vec<Value> = items
        .iter()
        .map(|i| {
            let twin = items.iter().any(|o| o.sha256 != i.sha256 && o.sha256.get(..8) == i.sha256.get(..8));
            let label = if twin { format!("P-{}", i.sha256) } else { picture_label(&i.sha256) };
            json!({
                "evidence": label,
                "type": i.mime,
                "bytes": i.size,
                "origin": i.origin,
                "captured_by": i.adapter,
                "captured_on": i.captured_at.date().to_string(),
            })
        })
        .collect();
    Ok(json!({"items": shown, "total": total}).to_string())
}

/// A box in the pixels the model saw.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct Seen {
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
}

/// The input of [`VIEW`].
#[derive(Debug, Deserialize)]
struct ViewIn {
    evidence: String,
    #[serde(default)]
    region: Option<Seen>,
}

pub fn read_view(input: &Map<String, Value>) -> Result<(Name, Option<Seen>), String> {
    let view: ViewIn = serde_json::from_value(Value::Object(input.clone())).map_err(|e| e.to_string())?;
    let name = Name::parse(&view.evidence)
        .ok_or_else(|| format!("{:?} is not the label of a picture", view.evidence))?;
    Ok((name, view.region))
}

/// Something the model is shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    pub image: ImagePart,
    /// What it is, in words the model can use with other tools.
    pub about: String,
}

/// The picture `raw`, or its part `name` stands for, or `seen` in that.
pub fn view(
    raw: &[u8],
    sha256: &str,
    part: Option<[u32; 4]>,
    seen: Option<Seen>,
    limits: ImageLimits,
) -> Result<View, String> {
    let label = picture_label(sha256);
    let picture = Picture::open(raw).map_err(|e| format!("{label} can't be shown: {e}"))?;
    let (width, height) = picture.size();
    let whole = [0, 0, width, height];
    if let Some([_, _, right, bottom]) = part
        && (right > width || bottom > height)
    {
        return Err(format!("{label} is {width}x{height} pixels, and that part reaches past its edge"));
    }
    let show = |part: Option<[u32; 4]>| -> Result<ImagePart, String> {
        let failed = |e: AdapterError| format!("{label} can't be shown: {}", e.message);
        let Some([l, t, r, b]) = part else { return prepare_image(raw, &label, limits).map_err(failed) };
        let cut = picture.crop(PixelBox { x: l, y: t, width: r - l, height: b - t });
        let png = cut.enlarged(ENLARGED.min(limits.max_edge)).png()?;
        prepare_image(&png, &format!("{label}[{l},{t},{r},{b}]"), limits).map_err(failed)
    };
    let image = show(part)?;
    let (image, part) = match seen {
        None => (image, part),
        Some(seen) => {
            let inside =
                within(part.unwrap_or(whole), (image.width(), image.height()), seen).ok_or_else(|| {
                    format!(
                        "the region has to be a box inside the {}x{} you saw",
                        image.width(),
                        image.height()
                    )
                })?;
            (show(Some(inside))?, Some(inside))
        }
    };
    let (w, h) = (image.width(), image.height());
    let about = match part {
        None => format!("{label}, {width}x{height} pixels, shown at {w}x{h}."),
        Some([l, t, r, b]) => format!(
            "{label}[{l},{t},{r},{b}], shown at {w}x{h}. In the pixels of {label} ({width}x{height}) it is x {l}, \
             y {t}, width {}, height {}.",
            r - l,
            b - t
        ),
    };
    Ok(View { image, about })
}

/// The box `seen` in the frame `part` as it was shown at `shown`, in the picture's own pixels: every
/// pixel it touches.
fn within(part: [u32; 4], shown: (u32, u32), seen: Seen) -> Option<[u32; 4]> {
    let axis = |from: f64, to: f64, shown: u32, start: u32, end: u32| {
        let shown = f64::from(shown);
        // A box of numbers, some of it inside.
        if !(from < to && from < shown && to > 0.0) {
            return None;
        }
        let size = f64::from(end - start);
        let low = (from.max(0.0) / shown * size).floor() as u32;
        let high = ((to.min(shown) / shown * size).ceil() as u32).clamp(low + 1, end - start);
        Some((start + low, start + high))
    };
    let (left, right) = axis(seen.left, seen.right, shown.0, part[0], part[2])?;
    let (top, bottom) = axis(seen.top, seen.bottom, shown.1, part[1], part[3])?;
    Some([left, top, right, bottom])
}

/// The bytes of a picture of the run's case, or why it can't be shown.
pub async fn read(ctx: &dyn RunContext, sha256: &str) -> Result<Result<Vec<u8>, String>, AdapterError> {
    let label = picture_label(sha256);
    let Some(file) = ctx.read_evidence(sha256).await? else {
        return Ok(Err(format!("the case has no evidence {label}")));
    };
    let mime = file.reference.mime.as_str();
    if !mime.starts_with("image/") {
        return Ok(Err(format!("{label} is {mime}, not a picture")));
    }
    let raw = tokio::fs::read(&file.path).await;
    Ok(raw.map_err(|e| format!("{label} could not be read: {}", e.kind())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    const SHA: &str = "ab12cd34ab12cd34ab12cd34ab12cd34ab12cd34ab12cd34ab12cd34ab12cd34";

    /// A picture whose every pixel says where it is.
    fn picture(width: u32, height: u32) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        image::RgbImage::from_fn(width, height, |x, y| image::Rgb([(x / 8) as u8, (y / 8) as u8, 90]))
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    fn seen(left: f64, top: f64, right: f64, bottom: f64) -> Option<Seen> {
        Some(Seen { left, top, right, bottom })
    }

    #[test]
    fn ai012_names_are_labels_parts_and_whole_hashes() {
        let name = |t: &str| Name::parse(t).map(|n| (n.hash, n.part));
        assert_eq!(name("P-ab12cd34"), Some(("ab12cd34".into(), None)));
        assert_eq!(name(" P-AB12CD34 "), Some(("ab12cd34".into(), None)));
        assert_eq!(name("P-ab12cd34[1, 2,30,40]"), Some(("ab12cd34".into(), Some([1, 2, 30, 40]))));
        assert_eq!(name(SHA), Some((SHA.into(), None)));
        for not in [
            "",
            "subject",
            "ab12cd34",
            "P-ab12cd3",
            "P-ab12cd3g",
            "P-ab12cd34[1,2,3]",
            "P-ab12cd34[5,2,5,4]",
            "P-ab12cd34[1,2,3,4",
            "P-ab12cd34[-1,2,3,4]",
        ] {
            assert_eq!(name(not), None, "{not}");
        }
    }

    #[test]
    fn ai012_a_part_of_a_part_is_found_in_the_picture_itself() {
        let raw = picture(2000, 1000);
        let limits = ImageLimits::edge(1000); // shown at half its size
        let whole = view(&raw, SHA, None, None, limits).unwrap();
        assert_eq!((whole.image.label(), whole.image.width()), ("P-ab12cd34", 1000));
        let part = view(&raw, SHA, None, seen(100.0, 50.0, 300.0, 150.0), limits).unwrap();
        assert_eq!(part.image.label(), "P-ab12cd34[200,100,600,300]");
        // 400 pixels, enlarged to the 1000 the model takes: 2.5 times.
        assert_eq!((part.image.width(), part.image.height()), (1000, 500));
        assert!(part.about.ends_with("it is x 200, y 100, width 400, height 200."), "{}", part.about);
        let name = Name::parse(part.image.label()).unwrap();
        let closer = view(&raw, SHA, name.part, seen(250.0, 250.0, 500.0, 500.0), limits).unwrap();
        assert_eq!(closer.image.label(), "P-ab12cd34[300,200,400,300]");
        assert_eq!((closer.image.width(), closer.image.height()), (400, 400)); // at most 4 times
        // The same part by its own name.
        let again = view(&raw, SHA, Name::parse(closer.image.label()).unwrap().part, None, limits).unwrap();
        assert_eq!(again.image, closer.image);
    }

    #[test]
    fn ai012_a_region_is_cut_to_the_picture_and_refused_outside_it() {
        let raw = picture(100, 100);
        let limits = ImageLimits::edge(1000);
        let label = |s| view(&raw, SHA, None, s, limits).map(|v| v.image.label().to_owned());
        assert_eq!(label(seen(-5.0, 90.0, 20.0, 900.0)).unwrap(), "P-ab12cd34[0,90,20,100]");
        assert_eq!(label(seen(99.9, 0.0, 100.0, 0.1)).unwrap(), "P-ab12cd34[99,0,100,1]");
        for bad in [
            seen(100.0, 0.0, 200.0, 10.0),
            seen(20.0, 0.0, 10.0, 10.0),
            seen(f64::NAN, 0.0, 10.0, 10.0),
            seen(0.0, -9.0, 10.0, 0.0),
        ] {
            assert!(label(bad).unwrap_err().contains("100x100"), "{bad:?}");
        }
        assert!(view(&raw, SHA, Some([0, 0, 101, 10]), None, limits).unwrap_err().contains("past its edge"));
        assert!(view(b"%PDF", SHA, None, None, limits).unwrap_err().starts_with("P-ab12cd34 can't be shown"));
    }

    #[test]
    fn ai012_the_input_of_a_view() {
        let read = |v: Value| read_view(v.as_object().unwrap());
        let (name, region) = read(json!({"evidence": "P-ab12cd34", "region": null})).unwrap();
        assert_eq!((name.hash.as_str(), region), ("ab12cd34", None));
        let region = json!({"left": 1, "top": 2, "right": 3.5, "bottom": 4});
        assert_eq!(
            read(json!({"evidence": "P-ab12cd34", "region": region})).unwrap().1,
            seen(1.0, 2.0, 3.5, 4.0)
        );
        assert!(read(json!({"evidence": "the subject"})).unwrap_err().contains("not the label"));
        assert!(read(json!({"region": null})).is_err());
    }
}
