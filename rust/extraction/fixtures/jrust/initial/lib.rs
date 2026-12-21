mod math;

use crate::math::twice;

fn helper(x: i32) -> i32 {
    x + 1
}

pub fn run(x: i32) -> i32 {
    twice(helper(x))
}
