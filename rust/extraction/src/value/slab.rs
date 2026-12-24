// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Lists of values that a `Value` owns without another allocation in between.
use super::Value;
use std::marker::PhantomData;
use std::ptr::NonNull;

/// How many values belong to the number that a slab keeps.
pub trait Count {
    fn of(number: u32) -> usize;
}

/// The number is the count itself.
pub struct Itself;

impl Count for Itself {
    fn of(number: u32) -> usize {
        number as usize
    }
}

/// Like `Box<[Value]>`, but it takes 12 bytes, so a tag fits beside it in 16.
#[repr(C, packed(4))]
pub struct Slab<C: Count> {
    number: u32,
    start: NonNull<Value>,
    owns: PhantomData<(Value, C)>,
}

// SAFETY: it owns its values as a box does, and `C` has no data.
unsafe impl<C: Count> Send for Slab<C> {}
// SAFETY: as above. A shared slab only gives shared values.
unsafe impl<C: Count> Sync for Slab<C> {}

impl<C: Count> Slab<C> {
    /// Gives the values back if the number stands for another count.
    pub fn new(number: u32, values: Vec<Value>) -> Result<Self, Vec<Value>> {
        if C::of(number) != values.len() {
            return Err(values);
        }
        let start = Box::into_raw(values.into_boxed_slice()).cast::<Value>();
        Ok(Self {
            number,
            // SAFETY: a box is never at null.
            start: unsafe { NonNull::new_unchecked(start) },
            owns: PhantomData,
        })
    }

    pub fn number(&self) -> u32 {
        self.number
    }

    fn raw(&self) -> *mut [Value] {
        let start = self.start;
        std::ptr::slice_from_raw_parts_mut(start.as_ptr(), C::of(self.number))
    }

    pub fn values(&self) -> &[Value] {
        // SAFETY: `new` took these from a box of this length, and `self` owns them.
        unsafe { &*self.raw() }
    }

    pub fn into_vec(self) -> Vec<Value> {
        let own = std::mem::ManuallyDrop::new(self);
        // SAFETY: as in `drop`, which does not run.
        unsafe { Box::from_raw(own.raw()) }.into_vec()
    }
}

impl<C: Count> Drop for Slab<C> {
    fn drop(&mut self) {
        // SAFETY: the box that `new` took apart, and nobody uses it afterwards.
        drop(unsafe { Box::from_raw(self.raw()) });
    }
}

impl<C: Count> Clone for Slab<C> {
    fn clone(&self) -> Self {
        let copy = Self::new(self.number, self.values().to_vec());
        copy.unwrap_or_else(|_| unreachable!("the count is the same"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::json;

    #[test]
    fn values_live_as_long_as_their_slab() {
        for count in [0, 1, 5] {
            let values: Vec<Value> = (0..count).map(|n| json!(["a longer text", n])).collect();
            let slab = Slab::<Itself>::new(count, values.clone()).unwrap_or_else(|_| panic!());
            let copy = slab.clone();
            assert_eq!(slab.number(), count);
            drop(slab);
            assert_eq!(copy.values(), values);
            assert_eq!(copy.into_vec(), values);
            assert!(Slab::<Itself>::new(count + 1, values).is_err());
        }
    }
}
