//! NFR-013: pairing, connecting and the channel, with every way a stranger could try to be one of
//! the two sides.
#![allow(clippy::unwrap_used)]

use heimdall_helper_protocol::{
    Handshake, Keys, MAX_MESSAGE, Opening, PairingCode, PublicKey, Purpose, Reader, SecureError, Writer,
};
use serde_json::{Value, json};

type Side = (Writer, Reader, PublicKey);

/// The two sides take turns, the helper first.
fn run(mut helper: Handshake, mut api: Handshake) -> Result<(Side, Side), SecureError> {
    while !helper.is_finished() || !api.is_finished() {
        let message = helper.write()?;
        api.read(&message)?;
        if !api.is_finished() {
            let message = api.write()?;
            helper.read(&message)?;
        }
    }
    Ok((helper.finish()?, api.finish()?))
}

fn connect_text() -> String {
    Opening::new(Purpose::Connect { helper_id: "h1".into() }).to_text()
}

fn connected(helper: &Keys, api: &Keys) -> (Side, Side) {
    let text = connect_text();
    run(
        Handshake::connect_as_helper(&text, helper, api.public()).unwrap(),
        Handshake::connect_as_api(&text, api, helper.public()).unwrap(),
    )
    .unwrap()
}

#[test]
fn pairing_with_the_code_gives_each_side_the_others_key() {
    let (helper, api, code) = (Keys::generate().unwrap(), Keys::generate().unwrap(), PairingCode::random());
    let text = Opening::new(Purpose::Pair).to_text();
    let typed = PairingCode::parse(&code.show().to_lowercase()).unwrap();
    let ((mut hw, _, seen_by_helper), (_, mut ar, seen_by_api)) = run(
        Handshake::pair_as_helper(&text, &helper, &typed).unwrap(),
        Handshake::pair_as_api(&text, &api, &code).unwrap(),
    )
    .unwrap();
    assert_eq!((seen_by_helper, seen_by_api), (api.public(), helper.public()));
    let sealed = hw.seal(&json!({"hello": "é"})).unwrap();
    assert!(!sealed.windows(5).any(|w| w == b"hello"));
    assert_eq!(ar.open::<Value>(&sealed).unwrap(), json!({"hello": "é"}));
}

#[test]
fn a_wrong_code_fails_on_whichever_side_is_genuine() {
    let (helper, api) = (Keys::generate().unwrap(), Keys::generate().unwrap());
    let text = Opening::new(Purpose::Pair).to_text();
    // The API meets a helper without the code: refused at its first message.
    let mut guesser = Handshake::pair_as_helper(&text, &helper, &PairingCode::random()).unwrap();
    let mut genuine = Handshake::pair_as_api(&text, &api, &PairingCode::random()).unwrap();
    assert_eq!(genuine.read(&guesser.write().unwrap()), Err(SecureError::Handshake));
    // The helper meets a program in Heimdall's place, which can only answer with rubbish or an echo.
    let code = PairingCode::random();
    let mut genuine = Handshake::pair_as_helper(&text, &helper, &code).unwrap();
    let first = genuine.write().unwrap();
    assert_eq!(genuine.read(&first), Err(SecureError::Handshake));
}

#[test]
fn only_the_paired_keys_connect() {
    let (helper, api, stranger) =
        (Keys::generate().unwrap(), Keys::generate().unwrap(), Keys::generate().unwrap());
    let text = connect_text();
    // A stranger that knows both public keys, posing as the helper.
    let mut posing = Handshake::connect_as_helper(&text, &stranger, api.public()).unwrap();
    let mut genuine = Handshake::connect_as_api(&text, &api, helper.public()).unwrap();
    assert_eq!(genuine.read(&posing.write().unwrap()), Err(SecureError::Handshake));
    // And posing as Heimdall: it can't even read the helper's first message.
    let mut genuine = Handshake::connect_as_helper(&text, &helper, api.public()).unwrap();
    let mut posing = Handshake::connect_as_api(&text, &stranger, helper.public()).unwrap();
    assert_eq!(posing.read(&genuine.write().unwrap()), Err(SecureError::Handshake));
    // The opening is part of what is proven: a changed helper id doesn't pass.
    let mut one = Handshake::connect_as_helper(&text, &helper, api.public()).unwrap();
    let other = Opening::new(Purpose::Connect { helper_id: "h2".into() }).to_text();
    let mut two = Handshake::connect_as_api(&other, &api, helper.public()).unwrap();
    assert_eq!(two.read(&one.write().unwrap()), Err(SecureError::Handshake));
}

#[test]
fn a_recorded_connection_can_not_be_played_again() {
    let (helper, api) = (Keys::generate().unwrap(), Keys::generate().unwrap());
    let text = connect_text();
    let mut h = Handshake::connect_as_helper(&text, &helper, api.public()).unwrap();
    let mut a = Handshake::connect_as_api(&text, &api, helper.public()).unwrap();
    let recorded_handshake = h.write().unwrap();
    a.read(&recorded_handshake).unwrap();
    h.read(&a.write().unwrap()).unwrap();
    let (mut writer, ..) = h.finish().unwrap();
    let recorded_hello = writer.seal(&json!("hello")).unwrap();
    let (_, mut reader, _) = a.finish().unwrap();
    assert_eq!(reader.open::<Value>(&recorded_hello).unwrap(), json!("hello"));

    // The API can't tell at once, which is why it waits for the first sealed message.
    let mut again = Handshake::connect_as_api(&text, &api, helper.public()).unwrap();
    again.read(&recorded_handshake).unwrap();
    again.write().unwrap();
    let (_, mut reader, _) = again.finish().unwrap();
    assert_eq!(reader.open::<Value>(&recorded_hello), Err(SecureError::Sealed));
    // In the helper's direction the answer itself is what doesn't open.
    let answer = {
        let mut a = Handshake::connect_as_api(&text, &api, helper.public()).unwrap();
        a.read(&recorded_handshake).unwrap();
        a.write().unwrap()
    };
    let mut h = Handshake::connect_as_helper(&text, &helper, api.public()).unwrap();
    h.write().unwrap();
    assert_eq!(h.read(&answer), Err(SecureError::Handshake));
}

#[test]
fn a_message_changed_repeated_left_out_or_cut_does_not_open() {
    let (helper, api) = (Keys::generate().unwrap(), Keys::generate().unwrap());
    let fresh = || connected(&helper, &api);

    let ((mut w, ..), (_, mut r, _)) = fresh();
    let mut changed = w.seal(&json!(1)).unwrap();
    changed[2] ^= 1;
    assert_eq!(r.open::<Value>(&changed), Err(SecureError::Sealed));

    let ((mut w, ..), (_, mut r, _)) = fresh();
    let first = w.seal(&json!(1)).unwrap();
    r.open::<Value>(&first).unwrap();
    assert_eq!(r.open::<Value>(&first), Err(SecureError::Sealed));

    let ((mut w, ..), (_, mut r, _)) = fresh();
    w.seal(&json!(1)).unwrap();
    assert_eq!(r.open::<Value>(&w.seal(&json!(2)).unwrap()), Err(SecureError::Sealed));

    // Cut exactly between two of Noise's pieces, where each piece that is left still opens.
    let ((mut w, ..), (_, mut r, _)) = fresh();
    let long = w.seal(&"x".repeat(100_000)).unwrap();
    assert!(long.len() > 65_535);
    assert_eq!(r.open::<Value>(&long[..65_535]), Err(SecureError::Sealed));

    // A side can't be made to take its own message for the other's.
    let ((mut w, mut own, _), _) = fresh();
    assert_eq!(own.open::<Value>(&w.seal(&json!(1)).unwrap()), Err(SecureError::Sealed));
    assert_eq!(own.open::<Value>(&[]), Err(SecureError::Sealed));
}

#[test]
fn messages_pass_up_to_the_limit_and_not_beyond() {
    let ((mut w, ..), (_, mut r, _)) = connected(&Keys::generate().unwrap(), &Keys::generate().unwrap());
    // With its quotes, each text is the size of the message; the middle ones sit at a piece's edge.
    for size in [2, 65_513, 65_514, 65_515, 65_516, 131_034, MAX_MESSAGE] {
        let text = "a".repeat(size - 2);
        let sealed = w.seal(&text).unwrap();
        assert!(sealed.len() <= heimdall_helper_protocol::secure::max_sealed());
        assert!(r.open::<String>(&sealed).unwrap() == text, "{size}");
    }
    assert_eq!(w.seal(&"a".repeat(MAX_MESSAGE - 1)), Err(SecureError::TooLarge));
}

#[test]
fn keys_are_stored_as_text_and_never_print() {
    let keys = Keys::generate().unwrap();
    let text = keys.to_secret_text();
    let read = Keys::from_secret_text(&text).unwrap();
    assert_eq!(read.public(), keys.public());
    // The private half is the same too: the pair still connects.
    connected(&read, &Keys::generate().unwrap());
    assert!(!format!("{keys:?}").contains(text.split('.').next().unwrap()));
    assert_eq!(PublicKey::from_text(&keys.public().to_text()), Ok(keys.public()));
    for bad in ["", "a.b", "AAAA.AAAA"] {
        assert_eq!(Keys::from_secret_text(bad).unwrap_err(), SecureError::NotAKey);
    }
}

#[test]
fn an_opening_is_read_back_and_rubbish_is_not() {
    let opening = Opening::new(Purpose::Connect { helper_id: "h1".into() });
    assert_eq!(opening.to_text(), r#"{"protocol":1,"purpose":"connect","helper_id":"h1"}"#);
    assert_eq!(Opening::read(&opening.to_text()), Some(opening));
    assert_eq!(Opening::read(r#"{"protocol":9,"purpose":"pair"}"#).unwrap().protocol, 9);
    let long = Opening::new(Purpose::Connect { helper_id: "h".repeat(2000) }).to_text();
    for bad in
        ["", "{}", r#"{"protocol":1,"purpose":"other"}"#, r#"{"protocol":1,"purpose":"connect"}"#, &long]
    {
        assert_eq!(Opening::read(bad), None, "{bad}");
    }
}
