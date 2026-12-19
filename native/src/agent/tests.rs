use super::merge::{Failure, ResultBytes, undo};

#[test]
fn byte_identity_precedes_text_restrictions() {
    assert!(matches!(
        undo(Some(&[0, 255]), Some(b""), Some(b"")),
        Ok(ResultBytes::Before)
    ));
    assert!(matches!(
        undo(None, None, Some(b"new")),
        Ok(ResultBytes::Current)
    ));
    assert!(matches!(
        undo(None, Some(b""), Some(b"x")),
        Err(Failure::ChangedFile)
    ));
    assert!(matches!(
        undo(Some(b"a"), Some(b"b"), Some(&[255])),
        Err(Failure::NonText)
    ));
}

#[test]
fn git_preserves_local_lines_and_rejects_conflicts() {
    let before = Some(b"a\r\nb\r\nc\r\nd\r\ne\r\n".as_slice());
    let after = Some(b"A\r\nb\r\nc\r\nd\r\ne\r\n".as_slice());
    let current = Some(b"A\r\nb\r\nc\r\nd\r\nE\r\n".as_slice());
    let Ok(ResultBytes::Merged(bytes)) = undo(before, after, current) else {
        panic!("expected clean merge")
    };
    assert_eq!(bytes, b"a\r\nb\r\nc\r\nd\r\nE\r\n");
    assert!(matches!(
        undo(Some(b"a\n"), Some(b"b\n"), Some(b"c\n")),
        Err(Failure::Conflict)
    ));
}
