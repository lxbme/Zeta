use zeta_rime::RimePinyinEngine;

#[test]
fn an_unavailable_schema_does_not_count_as_a_working_engine() {
    let root = tempfile::tempdir().unwrap();
    let user = root.path().join("user");
    std::fs::create_dir(&user).unwrap();
    std::fs::write(
        user.join("default.custom.yaml"),
        "patch:\n  schema_list:\n    - schema: old\n",
    )
    .unwrap();
    assert!(RimePinyinEngine::new(root.path(), &user, "rime_ice").is_err());
}
