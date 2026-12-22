// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Parts shared by the resolvers of C and C++, Objective-C, PHP and Ruby.

use super::Hit;
use crate::value::Value;

pub(super) mod table;
#[cfg(test)]
pub(super) mod testing;

/// A method of `object`, written as a class name or as a value.
pub(super) fn received<'a>(node: &'a Value, object: &str) -> Hit<'a> {
    let class = object.starts_with(char::is_uppercase) && !object.contains(['.', '(', ':', '-']);
    let (strategy, confidence) = if class {
        ("qualified-name", 0.85)
    } else {
        ("instance-method", 0.9)
    };
    Hit {
        node,
        strategy,
        confidence,
    }
}
