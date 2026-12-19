use super::{Action::*, Gate, address};

#[test]
fn normalizes_socket_addresses() {
    assert_eq!(address("::ffff:192.0.2.7"), address("192.0.2.7"));
    assert_eq!(
        address("2001:0db8:0:1::1%4"),
        address("2001:db8:0:1:aaaa::1")
    );
    assert_ne!(address("2001:0db8:0:2::1"), address("2001:db8:0:1:aaaa::1"));
}

#[test]
fn sliding_window_boundary_and_clear() {
    let mut gate = Gate::new(2, 60000, 3);
    gate.apply(Fail, "a", 100);
    gate.apply(Fail, "a", 200);
    assert_eq!(gate.apply(Wait, "a", 60099), 1);
    assert_eq!(gate.apply(Wait, "a", 60100), 0);
    gate.apply(Fail, "a", 60100);
    assert_eq!(gate.apply(Wait, "a", 60100), 1);
    gate.apply(Clear, "a", 60100);
    assert_eq!(gate.apply(Wait, "a", 60100), 0);
    assert!(gate.order.is_empty());
}

#[test]
fn eviction_follows_last_failure_and_preserves_others() {
    let mut gate = Gate::new(1, 300000, 2);
    for address in ["a", "b", "a"] {
        gate.apply(Fail, address, 100);
    }
    assert_eq!(gate.apply(Wait, "b", 100), 300);
    gate.apply(Fail, "c", 100);
    assert_eq!(gate.apply(Wait, "b", 100), 0);
    assert_eq!(gate.apply(Wait, "a", 100), 300);
    assert_eq!(gate.apply(Wait, "c", 100), 300);
    gate.apply(Reset, "", 100);
    assert!(gate.hits.is_empty() && gate.order.is_empty());
}
