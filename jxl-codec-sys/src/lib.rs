//! libjxl's C API, as bindgen reads `wrapper.h`: the encoder, the decoder,
//! the thread pool runner and the default colour management system. The
//! libraries are built from the vendored sources and linked statically.

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

include!(concat!(env!("OUT_DIR"), "/bindings.rs"));
