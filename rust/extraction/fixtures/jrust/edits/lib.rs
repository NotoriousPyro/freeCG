mod math;

use crate::math::triple;

fn helper(x: i32) -> i32 {
    x + 1
}

pub fn run(x: i32) -> i32 {
    triple(helper(x))
}
