/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The memory a thread compiles with.

use ak::Zone;

/// What a compile keeps its data in, apart from what the heap still holds of it. A thread that compiles has one, and
/// every compile of the thread uses it: a compile leaves nothing in it that the next one reads, only the memory.
/// The memory is in four ranges of address space that are the scratch's own, so all of it can go back to the system
/// at any time between two compiles (see `release_memory()`), whatever else the process allocated since.
pub struct Scratch {
    /// Where the graph of a compile is, with all the lists of its nodes, blocks and frame states. A compile starts
    /// with a zone that holds nothing.
    pub(crate) zone: Zone,
    /// Where the stages of a compile keep the data that only they use. The driver drops the data of the builder,
    /// and of each pass, when it ends. The register allocator keeps the allocation here, with its own work data,
    /// for the code generator, so those stay until the compile ends, with the data of the code generator and of the
    /// tables of the code.
    pub(crate) work: Zone,
    /// Where a stage that repeats a step keeps the data of one step, which the step drops when it ends. A stage
    /// keeps what lasts from one step to the next in `work`. So a stage whose steps each make data as large as the
    /// graph takes the memory of one step, not of all of them. A stage whose steps hand data on to later steps
    /// keeps that data in one of the two zones; when that zone holds much more than the data still in use, the
    /// stage moves the data in use to the other zone and resets the first (see `check_elimination`). The driver
    /// empties both after each stage.
    pub(crate) steps: [Zone; 2],
}

impl Default for Scratch {
    fn default() -> Self {
        Self::new()
    }
}

/// The most bytes that a zone of a compile gives out. It is address space, which costs nothing before it is used, and
/// it is far above what the largest function that the builder accepts takes.
// NB: Many Android kernels give a process 512 GiB of address space (39-bit addresses), and a renderer reserves most of
//     it for its heap, the cage of its primitive storage and the zones of the threads that parse its scripts. Four
//     zones of 16 GiB for each compile thread could ask for more than was left while a page loads, and a reservation
//     that fails ends the process. A compile that used 4 GiB of one zone would run a phone out of memory anyway.
#[cfg(target_os = "android")]
const ZONE_LIMIT: usize = 1 << 32;
#[cfg(not(target_os = "android"))]
const ZONE_LIMIT: usize = 1 << 34;

/// The most bytes of memory that each zone keeps for the next compile of the thread. A compile that needs more takes
/// it from the system and gives it back at its end, so that one large function does not make the thread keep its
/// peak for as long as compiles keep coming.
const SPARE_GRAPH_BYTES: usize = 256 * 1024;
const SPARE_WORK_BYTES: usize = 256 * 1024;
const SPARE_STEP_BYTES: usize = 128 * 1024;
const SPARE_OTHER_STEP_BYTES: usize = 64 * 1024;

impl Scratch {
    /// A scratch, which takes no memory before a compile uses it.
    pub fn new() -> Self {
        Self {
            zone: Zone::new(ZONE_LIMIT, c"JIT graph"),
            work: Zone::new(ZONE_LIMIT, c"JIT work"),
            steps: [Zone::new(ZONE_LIMIT, c"JIT step"), Zone::new(ZONE_LIMIT, c"JIT step 2")],
        }
    }

    /// Drops the data of the compile that ended. Each zone keeps its spare size of memory, so that the next compile of
    /// the thread does not take that from the system again: a thread that has no compile for a while gives it back
    /// too (see `release_memory()`).
    pub(crate) fn end_compile(&mut self) {
        let [step, other_step] = &mut self.steps;
        for (zone, spare) in [
            (&mut self.zone, SPARE_GRAPH_BYTES),
            (&mut self.work, SPARE_WORK_BYTES),
            (step, SPARE_STEP_BYTES),
            (other_step, SPARE_OTHER_STEP_BYTES),
        ] {
            zone.reset();
            zone.trim(spare);
        }
    }

    /// Gives the memory of the scratch back to the system, and its address space too, which a process with little of
    /// it needs for other work while its compile threads are idle (see `ZONE_LIMIT`). The next compile takes both
    /// again.
    pub fn release_memory(&mut self) {
        // NB: A zone that is only trimmed keeps its address space. New zones have none until they give out memory.
        *self = Self::new();
    }
}
