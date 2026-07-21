//! Decode limits for descriptor sets.
//!
//! buffa bounds the memory a decode may commit to repeated, map, string and
//! bytes elements, defaulting to 32 MiB. That budget is an amplification
//! defence for untrusted input, and descriptor sets are a poor fit for it: the
//! budget is charged per element on struct size rather than on encoded bytes,
//! and the descriptor structs are large. A 400-file schema producing a 48 MB
//! descriptor set exceeds the default; anthropics/buffa#331 measures the
//! footprint of real descriptor sets at roughly 6x their encoded size, which
//! puts the practical ceiling near 5 MB of descriptors.
//!
//! Code generation does not read untrusted input. A `CodeGeneratorRequest`
//! arrives on stdin from the `protoc` the developer just ran, and a
//! `FileDescriptorSet` is the output of a compiler this build script invoked
//! or a file the build points at. Bounding those buys nothing and costs the
//! ability to generate from a large schema, so the tooling paths raise the
//! budget to a ceiling no legitimate descriptor set can reach.
//!
//! This is deliberately not a blanket lift. Anything that decodes a
//! descriptor set supplied at *runtime* — a reflection service handed bytes
//! by its caller — stays bounded, because there the amplification defence is
//! doing its job.

/// Element-memory budget for descriptor sets from the local toolchain.
///
/// Sized to clear any legitimate input rather than to defend against a
/// hostile one. buffa refuses to decode more than 2 GiB of protobuf, and the
/// element footprint of a descriptor set runs several times its encoded size,
/// so a maximum-size set needs somewhere in the low tens of gigabytes. 16 GiB
/// clears that with room to spare.
///
/// It is finite rather than `usize::MAX` because footprint is not bounded by
/// the input ceiling: an empty `FileDescriptorProto` is about two bytes on the
/// wire and a 704-byte struct in memory, so a crafted 2 GiB set could ask for
/// hundreds of gigabytes. Lifting the budget entirely would answer that with
/// an OOM kill; a ceiling answers it with an error.
const TOOLING_ELEMENT_MEMORY_LIMIT: u64 = 16 * 1024 * 1024 * 1024;

/// Decode options for a descriptor set produced by the local toolchain.
///
/// Raises the element-memory budget to 16 GiB — a ceiling no real descriptor
/// set reaches, since buffa refuses more than 2 GiB of input. That budget is a
/// defence against untrusted input, and a compiler's own output is not that.
/// Every other buffa limit is left at its default.
#[must_use]
pub fn trusted_descriptor_options() -> buffa::DecodeOptions {
    // Saturates on a 32-bit host, where the address space is the real ceiling.
    let limit = usize::try_from(TOOLING_ELEMENT_MEMORY_LIMIT).unwrap_or(usize::MAX);
    buffa::DecodeOptions::new().with_element_memory_limit(limit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use buffa::Message as _;
    use buffa_codegen::generated::descriptor::{FileDescriptorProto, FileDescriptorSet};

    /// Build a set large enough to exceed buffa's default element-memory
    /// budget. The budget charges `size_of::<FileDescriptorProto>()` per
    /// element rather than encoded bytes, so a set of many small files trips
    /// it while staying modest on the wire — which is exactly why descriptor
    /// sets hit it at a few megabytes.
    fn over_budget_set() -> Vec<u8> {
        let files = (0..80_000)
            .map(|i| FileDescriptorProto {
                name: Some(format!("f{i}.proto")),
                ..Default::default()
            })
            .collect();
        FileDescriptorSet {
            file: files,
            ..Default::default()
        }
        .encode_to_vec()
    }

    /// The control. Without this failing at the default, the test below would
    /// pass whether or not the options do anything.
    #[test]
    fn the_default_budget_rejects_a_large_descriptor_set() {
        let bytes = over_budget_set();
        assert!(
            matches!(
                FileDescriptorSet::decode_from_slice(&bytes),
                Err(buffa::DecodeError::ElementMemoryLimitExceeded)
            ),
            "fixture no longer exceeds the default budget ({} encoded bytes); \
             raise the file count so this still covers what it claims to",
            bytes.len()
        );
    }

    #[test]
    fn the_tooling_options_accept_a_large_descriptor_set() {
        let bytes = over_budget_set();
        let set = trusted_descriptor_options()
            .decode_from_slice::<FileDescriptorSet>(&bytes)
            .expect("a compiler's own output must decode however large");
        assert_eq!(set.file.len(), 80_000);
    }
}
