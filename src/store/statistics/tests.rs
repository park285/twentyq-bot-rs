use super::*;

#[test]
fn completion_id_matches_a_persisted_receipt_with_special_characters() {
    let actual = session_id("room<1>", "FOOD&DRINK", "msg\u{2028}x").unwrap();
    assert_eq!(
        actual,
        "completion:msg:58c60c3d916446b01fa18c87d48fa9b64cb1c5917bb7849cad045576f219d6b6"
    );
}
