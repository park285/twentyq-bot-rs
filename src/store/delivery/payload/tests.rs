use crate::messages::chunks::split;

#[test]
fn chunk_boundaries_match_the_persisted_go_cursor() {
    let input = format!("{}\n나\n{}", "가".repeat(499), "다".repeat(501));
    assert_eq!(
        split(&input).collect::<Vec<_>>(),
        ["가".repeat(499), "나".into(), "다".repeat(500), "다".into()]
    );
    assert!(split("\n가\n\n나\n").eq(["가\n\n나\n"]));
    assert_eq!(split(&format!("{}\n끝", "이".repeat(498))).count(), 1);
    assert!(split("").eq([""]));
}
