//! The signing half of make_fixtures.sh: `make_fixtures OUT_DIR WORK_DIR`.

use std::error::Error;
use std::fs;
use std::io::Cursor;
use std::path::Path;

use c2pa::{Builder, Context, Signer, SigningAlg, create_signer};
use serde_json::{Value, json};

type Outcome<T> = Result<T, Box<dyn Error>>;

fn manifest(title: &str, actions: Value) -> String {
    json!({
        "title": title,
        "claim_generator_info": [{"name": "Heimdall fixture maker", "version": "1.0"}],
        "assertions": [{"label": "c2pa.actions.v2", "data": {"actions": actions}}],
    })
    .to_string()
}

fn builder(definition: String) -> Outcome<Builder> {
    Ok(Builder::from_context(Context::new()).with_definition(definition)?)
}

fn sign(mut builder: Builder, signer: &dyn Signer, mime: &str, source: &[u8]) -> Outcome<Vec<u8>> {
    let mut signed = Cursor::new(Vec::new());
    builder.sign(signer, mime, &mut Cursor::new(source), &mut signed)?;
    Ok(signed.into_inner())
}

fn main() -> Outcome<()> {
    let args: Vec<String> = std::env::args().collect();
    let (out, work) = (Path::new(&args[1]), Path::new(&args[2]));
    let signer =
        create_signer::from_files(work.join("chain.pem"), work.join("signer.pk8"), SigningAlg::Es256, None)?;
    let plain = fs::read(out.join("plain.jpg"))?;

    let created = json!([{
        "action": "c2pa.created",
        "when": "2026-12-01T10:00:00Z",
        "softwareAgent": {"name": "Test camera", "version": "2.1"},
        "digitalSourceType": "http://cv.iptc.org/newscodes/digitalsourcetype/digitalCapture",
    }]);
    let signed =
        sign(builder(manifest("signed.jpg", created.clone()))?, signer.as_ref(), "image/jpeg", &plain)?;
    fs::write(out.join("signed.jpg"), &signed)?;

    // One bit of the picture changed after signing.
    let mut tampered = signed.clone();
    let at = tampered.len() - 200;
    tampered[at] ^= 1;
    fs::write(out.join("tampered.jpg"), &tampered)?;

    // An AI edit of the signed picture, which stays inside as the parent ingredient; and the same edit
    // of the changed one, whose failed check the edit's own signature covers.
    for (name, parent, bytes) in
        [("edited.jpg", "signed.jpg", &signed), ("laundered.jpg", "tampered.jpg", &tampered)]
    {
        let edited = json!([
            {"action": "c2pa.edited", "softwareAgent": {"name": "Test editor"},
             "digitalSourceType": "http://cv.iptc.org/newscodes/digitalsourcetype/compositeWithTrainedAlgorithmicMedia"},
        ]);
        let mut edit = builder(manifest(name, edited))?;
        edit.set_intent(c2pa::BuilderIntent::Edit);
        edit.add_ingredient_from_stream(
            json!({"title": parent, "relationship": "parentOf"}).to_string(),
            "image/jpeg",
            &mut Cursor::new(bytes),
        )?;
        fs::write(out.join(name), sign(edit, signer.as_ref(), "image/jpeg", &plain)?)?;
    }

    // Only a link to a manifest kept elsewhere.
    let mut remote = builder(manifest("remote.jpg", created.clone()))?;
    remote.set_no_embed(true);
    remote.set_remote_url("https://manifests.example/remote.c2pa");
    fs::write(out.join("remote.jpg"), sign(remote, signer.as_ref(), "image/jpeg", &plain)?)?;

    let video = fs::read(work.join("plain.mp4"))?;
    fs::write(
        out.join("signed.mp4"),
        sign(builder(manifest("signed.mp4", created))?, signer.as_ref(), "video/mp4", &video)?,
    )?;
    Ok(())
}
