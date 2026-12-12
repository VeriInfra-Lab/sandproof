//! Extract the actual synchronous production predicate.
#[path = "../../../crates/host/controller/service/src/application/branching/observation_guard.rs"]
mod observation_guard;

pub fn route_matches(request: bool, center: bool, kind: bool, parent: bool, port: bool) -> bool {
    observation_guard::metadata_matches((request, center, kind, parent, port))
}

#[cfg(test)]
#[test]
fn exact_metadata_including_parent_generation() {
    for input in 0u8..32 {
        let bit = |n| input & (1u8 << n) != 0u8;
        assert_eq!(
            route_matches(bit(0), bit(1), bit(2), bit(3), bit(4)),
            input == 31,
            "all five observations must match, including the full native parent"
        );
    }
}
