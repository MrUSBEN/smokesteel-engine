//! Project table files (`live::write_table` / `load_table`): a separate test binary, since it edits global tables.
use smokesteel_core::live;

#[test]
fn table_file_round_trip_and_edit() {
    for t in live::tables() {
        let text = live::write_table(t);
        let (n, bad) = live::load_table(t, &text);
        assert!(bad.is_empty(), "{}: {:?}", t.name, &bad[..bad.len().min(3)]);
        assert_eq!(n, (t.rows)() * (t.knobs)().len(), "{}", t.name);
        for i in 0..(t.rows)() {
            for k in 0..(t.knobs)().len() {
                assert_eq!((t.get)(i, k).to_bits(), (t.get_default)(i, k).to_bits(), "{} row {i} knob {k}", t.name);
            }
        }
    }
    // an edited value applies; a missing line goes back to the built-in value; nonsense is reported
    let t = live::tables().iter().find(|t| t.name == "materials").unwrap();
    let (row, knob) = ((t.row_name)(1), (t.knobs)()[0]);
    let text = format!("[{row}]\n{knob} = 123.5\n[no such row]\nbogus line\n");
    let (n, bad) = live::load_table(t, &text);
    assert_eq!(n, 1);
    assert_eq!(bad.len(), 2);
    assert_eq!((t.get)(1, 0), 123.5);
    let (_, _) = live::load_table(t, "");
    assert_eq!((t.get)(1, 0).to_bits(), (t.get_default)(1, 0).to_bits());
}
