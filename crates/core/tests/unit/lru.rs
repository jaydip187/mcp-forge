use super::*;

#[test]
fn least_recently_used_is_evicted() {
    let mut c = Lru::new(2);
    assert_eq!(c.insert("a", 1), None);
    assert_eq!(c.insert("b", 2), None);
    assert_eq!(c.insert("c", 3), Some(("a", 1)));
    assert_eq!(c.len(), 2);
    assert_eq!(c.get(&"a"), None);
}

#[test]
fn get_refreshes_recency() {
    let mut c = Lru::new(2);
    c.insert("a", 1);
    c.insert("b", 2);
    assert_eq!(c.get(&"a"), Some(&1));
    assert_eq!(c.insert("c", 3), Some(("b", 2)));
    assert_eq!(c.get(&"a"), Some(&1));
    assert_eq!(c.get(&"c"), Some(&3));
}

#[test]
fn replacing_a_key_evicts_nothing() {
    let mut c = Lru::new(2);
    c.insert("a", 1);
    c.insert("b", 2);
    assert_eq!(c.insert("a", 10), None);
    assert_eq!(c.len(), 2);
    assert_eq!(c.get(&"a"), Some(&10));
}

#[test]
fn remove_works() {
    let mut c = Lru::new(2);
    c.insert("a", 1);
    assert_eq!(c.remove(&"a"), Some(1));
    assert_eq!(c.remove(&"a"), None);
    assert_eq!(c.len(), 0);
}
