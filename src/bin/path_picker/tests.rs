use super::*;

#[test]
fn resolves_an_exact_file_even_without_home_or_a_parent_listing() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("selected.md");
    fs::write(&file, "fixture").unwrap();
    let listing = browse_with(
        Browse {
            version: VERSION,
            path: Some(display(&file).unwrap()),
            hidden: true,
        },
        None,
        |_, _| Err(io::Error::from(io::ErrorKind::PermissionDenied)),
    )
    .unwrap();
    let selected = listing.file.unwrap();
    assert_eq!(
        selected.path,
        display(&file.canonicalize().unwrap()).unwrap()
    );
    assert_eq!(selected.bytes, Some(7));
    assert!(listing.home.is_none());
    assert!(listing.entries.is_empty());
    assert!(matches!(listing.listing_status, ListingStatus::Unavailable));
}

#[test]
fn oversized_encoding_is_replaced_by_one_error_before_writing_stdout() {
    let output = encode(error("fixture", "x".repeat(RESPONSE_BYTES)));
    let json: serde_json::Value = serde_json::from_slice(&output).unwrap();
    assert_eq!(json["version"], VERSION);
    assert_eq!(json["status"], "error");
    assert_eq!(json["code"], "response_too_large");
}
