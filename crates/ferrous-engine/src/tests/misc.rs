//! Misc engine tests.

use super::*;

mod vertical_demand_tests {
    use super::vertical_demanded;

    #[test]
    fn a_configured_vertical_canvas_alone_is_not_a_consumer() {
        assert!(!vertical_demanded(false, false, false));
        assert!(vertical_demanded(true, false, false));
        assert!(vertical_demanded(false, true, false));
        assert!(vertical_demanded(false, false, true));
    }
}
