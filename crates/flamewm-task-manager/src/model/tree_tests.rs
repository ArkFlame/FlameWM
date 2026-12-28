use super::*;

fn proc_at(pid: u32, ppid: u32) -> Process {
    Process {
        pid,
        ppid,
        ..Process::default()
    }
}

#[test]
fn stat_parses_parent_pid_after_comm_with_parens() {
    let text = "42 (a (b) c) S 7 42 42 0 -1 0 0 0 0 0 1 2 0 0 20 0 1 0 100 0 5 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0";
    let p = parse_stat(42, text, 4096).expect("parse");
    assert_eq!(p.ppid, 7);
    assert_eq!(&*p.name, "a (b) c");
}

#[test]
fn depths_follow_parent_chain_and_stop_at_missing_or_cyclic_parents() {
    let mut list = vec![
        proc_at(1, 0),
        proc_at(10, 1),
        proc_at(11, 10),
        proc_at(20, 999),
        proc_at(30, 31),
        proc_at(31, 30),
    ];
    assign_depths(&mut list);
    let depth = |pid| list.iter().find(|p| p.pid == pid).unwrap().depth;
    assert_eq!(depth(1), 0);
    assert_eq!(depth(10), 1);
    assert_eq!(depth(11), 2);
    assert_eq!(depth(20), 0);
    assert!(depth(30) <= 32 && depth(31) <= 32);
}
