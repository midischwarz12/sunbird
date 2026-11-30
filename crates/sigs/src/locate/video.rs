//! Linux video playback's decoder allowlist and HTTP source check.

use iced_x86::{
   Decoder,
   DecoderOptions,
   FlowControl,
   Instruction,
   InstructionInfoFactory,
   Mnemonic,
   OpAccess,
   OpKind,
   Register,
};
use phoenix_hook::{
   arm64::Insn,
   image::Image,
};

use crate::{
   Found,
   index::{
      Func,
      Index,
      Isa,
      Native,
      Op,
      Step,
      flow::{
         self,
         Val,
      },
      op::Value,
   },
   locate::{
      CodePatch,
      arm64_b,
   },
   one,
};

/// The first argument of `gst_uri_protocol_is_supported` in the HTTP fallback.
/// `GStreamer` uses 1 for URI sinks and 2 for URI sources.
pub fn http_source_check(ix: &Index<'_>) -> Found<CodePatch> {
   if !matches!(ix.isa, Isa::X86_64 { win64: false }) {
      return Err("HTTP video source check needs Linux x86-64".into());
   }
   let member = uri_check_member(ix)?;
   let fallback = ix.literal(
      b"video: GStreamer has no http(s) source plugin (souphttpsrc); fetching through the app's HTTP client",
   );
   let sites = fallback
      .iter()
      .flat_map(|func| {
         func
            .steps()
            .windows(6)
            .filter_map(|steps| uri_type_byte(ix, member, steps))
            .collect::<Vec<_>>()
      })
      .collect::<Vec<_>>();
   CodePatch::at(ix, one("HTTP video source check", &sites)?, &[2])
}

/// Follows the loaded symbol from the lookup result into the published API
/// table.
fn uri_check_member(ix: &Index<'_>) -> Found<isize> {
   let symbols = ix.text(b"gst_uri_protocol_is_supported");
   let symbol = one("URI protocol symbol", &symbols)?;
   let loaders = ix.loaders(symbol..symbol + 1);
   let loader = one(
      "GStreamer API loader",
      &loaders.iter().copied().collect::<Vec<_>>(),
   )?;
   let steps = loader.steps();
   let sp = ix.isa.sp();
   let (saved_at, spill) = lookup_spill(ix, &steps, symbol)?;
   let slots = steps
      .windows(2)
      .filter_map(|pair| {
         let [load, store] = pair else { return None };
         let (source, destination) = stack_transfer(ix, load, store)?;
         (load.at > saved_at
            && source == spill
            && !stack_slot_written(ix, &steps, saved_at, load.at, spill))
         .then_some((store.at, destination))
      })
      .collect::<Vec<_>>();
   let (stored_at, slot) = one("URI protocol API table slot", &slots)?;
   let members = steps
      .windows(4)
      .filter_map(|window| {
         let [source, count, dest, copy] = window else {
            return None;
         };
         let Op::Offset {
            reg: src,
            base,
            offset,
         } = source.op
         else {
            return None;
         };
         let Op::Imm { reg: len, value } = count.op else {
            return None;
         };
         let Op::Move { dst, .. } = dest.op else {
            return None;
         };
         let member = slot.checked_sub(offset)?;
         (copy.at > stored_at
            && base == sp
            && Some(src) == ix.isa.arg(1)
            && Some(len) == ix.isa.arg(2)
            && Some(dst) == ix.isa.arg(0)
            && flow::calls(copy)
            && u64::try_from(member.checked_add(8)?).ok()? <= value
            && member >= 0
            && !stack_slot_written(ix, &steps, stored_at, copy.at, slot))
         .then_some(member)
      })
      .collect::<Vec<_>>();
   one("URI protocol API table member", &members)
}

fn lookup_spill(ix: &Index<'_>, steps: &[Step], symbol: usize) -> Found<(usize, isize)> {
   let isa = ix.isa;
   let sp = isa.sp();
   let mut info = InstructionInfoFactory::new();
   let spills = steps
      .windows(11)
      .filter_map(|steps| {
         let [
            name,
            result,
            setup @ ..,
            lookup,
            tag,
            check,
            branch,
            load,
            store,
         ] = steps
         else {
            return None;
         };
         let Op::Addr { reg, target } = name.op else {
            return None;
         };
         let Op::Offset {
            reg: out,
            base,
            offset,
         } = result.op
         else {
            return None;
         };
         if !unindexed(ix, tag) {
            return None;
         }
         let Op::Load {
            reg: tag,
            base: tag_base,
            offset: tag_slot,
            size: 1,
         } = tag.op
         else {
            return None;
         };
         let (pointer, spill) = stack_transfer(ix, load, store)?;
         let protected = (1_u32 << reg) | (1_u32 << out);
         (target == symbol
            && Some(reg) == isa.arg(4)
            && Some(out) == isa.arg(0)
            && base == sp
            && tag_base == sp
            && tag_slot == offset
            && matches!(lookup.op, Op::Call(_))
            && setup.iter().all(|step| {
               step.writes & protected == 0
                  && !flow::calls(step)
                  && x86_instruction(ix, step).is_some_and(|insn| {
                     !info.info(&insn).used_registers().iter().any(|used| {
                        used.register().full_register() == Register::RSP && writes(used.access())
                     })
                  })
            })
            && matches!(branch.op, Op::Branch(_))
            && check.op
               == (Op::Cmp {
                  reg:   tag,
                  value: 255,
               })
            && offset.checked_add(8) == Some(pointer))
         .then_some((store.at, spill))
      })
      .collect::<Vec<_>>();
   one("URI protocol pointer spill", &spills)
}

fn stack_transfer(ix: &Index<'_>, load: &Step, store: &Step) -> Option<(isize, isize)> {
   let Op::Load {
      reg,
      base,
      offset: source,
      size: 8,
   } = load.op
   else {
      return None;
   };
   let Op::Store {
      value: Value::Reg(value),
      base: target,
      offset,
      size: 8,
   } = store.op
   else {
      return None;
   };
   let sp = ix.isa.sp();
   (base == sp && target == sp && reg == value && unindexed(ix, load) && unindexed(ix, store))
      .then_some((source, offset))
}

fn x86_instruction(ix: &Index<'_>, step: &Step) -> Option<Instruction> {
   let bytes = ix.image.read(step.at, usize::from(step.len))?;
   Some(Decoder::new(64, bytes, DecoderOptions::NONE).decode())
}

fn unindexed(ix: &Index<'_>, step: &Step) -> bool {
   x86_instruction(ix, step).is_some_and(|insn| insn.memory_index() == Register::None)
}

const fn writes(access: OpAccess) -> bool {
   matches!(
      access,
      OpAccess::Write | OpAccess::CondWrite | OpAccess::ReadWrite | OpAccess::ReadCondWrite
   )
}

fn stack_slot_written(
   ix: &Index<'_>,
   steps: &[Step],
   after: usize,
   before: usize,
   slot: isize,
) -> bool {
   let mut info = InstructionInfoFactory::new();
   steps
      .iter()
      .filter(|step| after < step.at && step.at < before)
      .any(|step| {
         let Some(insn) = x86_instruction(ix, step) else {
            return true;
         };
         info.info(&insn).used_memory().iter().any(|memory| {
            if memory.base() != Register::RSP || !writes(memory.access()) {
               return false;
            }
            let Ok(offset) = isize::try_from(memory.displacement().cast_signed()) else {
               return true;
            };
            let Ok(size) = isize::try_from(memory.memory_size().size()) else {
               return true;
            };
            memory.index() != Register::None
               || (offset < slot.saturating_add(8) && offset.saturating_add(size) > slot)
         })
      })
}

fn uri_type_byte(ix: &Index<'_>, member: isize, steps: &[Step]) -> Option<usize> {
   let [kind, scheme, table, call, result, restore] = steps else {
      return None;
   };
   let Op::Imm {
      reg: kind_arg,
      value: 1 | 2,
   } = kind.op
   else {
      return None;
   };
   let Op::Move {
      dst: scheme_arg,
      src,
   } = scheme.op
   else {
      return None;
   };
   let Op::Load {
      reg: api,
      base,
      size: 8,
      ..
   } = table.op
   else {
      return None;
   };
   if Some(kind_arg) != ix.isa.arg(0)
      || Some(scheme_arg) != ix.isa.arg(1)
      || base != ix.isa.sp()
      || api == kind_arg
      || api == scheme_arg
      || src == kind_arg
      || !unindexed(ix, table)
      || !unindexed(ix, restore)
      || !matches!(result.op, Op::Move { src, .. } if src == ix.isa.ret())
      || restore.op
         != (Op::Store {
            value:  Value::Imm(0),
            base:   src,
            offset: 0,
            size:   1,
         })
   {
      return None;
   }
   let bytes = |step: &Step| ix.image.read(step.at, usize::from(step.len));
   let call = x86_instruction(ix, call)?;
   if call.flow_control() != FlowControl::IndirectCall
      || call.op0_kind() != OpKind::Memory
      || !call.memory_base().is_gpr64()
      || call.memory_base().number() != usize::from(api)
      || call.memory_index() != Register::None
      || isize::try_from(call.memory_displacement64().cast_signed()).ok()? != member
   {
      return None;
   }
   let mut decoder = Decoder::new(64, bytes(kind)?, DecoderOptions::NONE);
   let mov = decoder.decode();
   let offsets = decoder.get_constant_offsets(&mov);
   if mov.mnemonic() != Mnemonic::Mov
      || !mov.op0_register().is_gpr32()
      || mov.op1_kind() != OpKind::Immediate32
      || offsets.immediate_size() != 4
   {
      return None;
   }
   kind.at.checked_add(offsets.immediate_offset())
}

/// The allowed `(plugin, element)` fallbacks, in Discord's order. Newer
/// builds dropped `vp9dec`.
const FALLBACKS: [&[(&[u8], &[u8])]; 2] = [
   &[
      (b"vpx", b"vp8dec"),
      (b"vpx", b"vp9dec"),
      (b"dav1d", b"dav1ddec"),
   ],
   &[(b"vpx", b"vp8dec"), (b"dav1d", b"dav1ddec")],
];
/// The other table `contains` checks: the demuxers, parsers and audio
/// decoders playback allows.
const ALLOWLIST_LEN: u64 = 22;
/// A `(&str, &str)`: two pointer and length pairs.
const ENTRY: usize = 32;

/// The fallback table and the `<[(&str, &str)]>::contains` that checks a
/// `GStreamer` `(plugin, element)` against it.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct VideoFallbacks {
   /// `[(plugin, element); N]`, ending in `("dav1d", "dav1ddec")`.
   pub table:    usize,
   /// `fn(key: &(&str, &str), table, len) -> bool`.
   pub contains: usize,
}

/// The table and `contains`.
///
/// Every check of the table loads it into the second argument with its length
/// in the third, then calls `contains`. Every caller of `contains` passes that
/// length, the allowlist's 22, or a slice it read from memory, so the hook
/// lands on `(&str, &str)` checks alone.
pub fn video_fallbacks(ix: &Index<'_>) -> Found<VideoFallbacks> {
   let (table, len) = fallback_table(ix.image)?;
   let len = Val::Imm(len as u64);
   let checks = calls_passing(ix, ix.loaders(table..table + 1), |passed| {
      passed == Val::Addr(table)
   })?;
   if checks.is_empty() {
      return Err(format!(
         "no call passes the video fallback table {table:#x}"
      ));
   }
   let mut callees = checks
      .iter()
      .map(|call| {
         if call.len == len {
            Ok(call.callee)
         } else {
            Err(format!(
               "{:#x} checks the video fallbacks with length {:?}",
               call.site, call.len
            ))
         }
      })
      .collect::<Found<Vec<_>>>()?;
   callees.sort_unstable();
   callees.dedup();
   let contains = one("video fallback contains", &callees)?;
   let sites = ix.call_sites(contains);
   // Every table check is one of these calls, so the constraint below covers
   // them rather than an empty list.
   if let Some(missing) = checks.iter().find(|call| !sites.contains(&call.site)) {
      return Err(format!(
         "{:#x} is no call site of {contains:#x}",
         missing.site
      ));
   }
   // ELF arm64 reaches `contains` through a linker veneer, whose callers hold
   // the calls.
   let flat = ix.func(contains)?.flat_call_sites();
   let mut users = flat
      .iter()
      .filter_map(|&site| ix.function(site))
      .collect::<Vec<_>>();
   users.sort_unstable_by_key(|func| func.start);
   users.dedup_by_key(|func| func.start);
   let calls = calls_passing(ix, users, |_| true)?
      .into_iter()
      .filter(|call| call.callee == contains)
      .collect::<Vec<_>>();
   if calls.len() != flat.len() {
      return Err(format!(
         "{} of {contains:#x}'s {} calls decode",
         calls.len(),
         flat.len()
      ));
   }
   // 2.0.100825 also checks a slice read from memory, whose length is only
   // known at run time. The detour tells the tables apart by address.
   let runtime_slice =
      |call: &Check| !matches!(call.table, Val::Addr(_)) && !matches!(call.len, Val::Imm(_));
   if let Some(other) = calls
      .iter()
      .find(|call| call.len != len && call.len != Val::Imm(ALLOWLIST_LEN) && !runtime_slice(call))
   {
      return Err(format!(
         "{:#x} calls {contains:#x} with length {:?}, not an allowlist check",
         other.site, other.len
      ));
   }
   crate::locate::entry_hookable(ix, contains)?;
   Ok(VideoFallbacks {
      table,
      contains,
   })
}

/// The `[(&str, &str); N]` holding one of [`FALLBACKS`] and its length, found
/// through its relocated string slices.
fn fallback_table(image: &Image<'_>) -> Found<(usize, usize)> {
   // The length is checked before the read, since a slot that isn't a slice
   // can hold any length and `Image::read` adds it to the offset unchecked.
   let holds = |slot: usize, text: &[u8]| {
      image.read_usize(slot + 8) == Some(text.len())
         && image
            .read_usize(slot)
            .and_then(|ptr| image.read(ptr, text.len()))
            == Some(text)
   };
   let is_table = |table: usize, entries: &[(&[u8], &[u8])]| {
      entries.iter().enumerate().all(|(index, &(plugin, element))| {
         let entry = table + index * ENTRY;
         holds(entry, plugin) && holds(entry + 16, element)
      })
   };
   let slots = image
      .find_data(b"dav1ddec")
      .into_iter()
      .flat_map(|name| image.pointers_to(name))
      .collect::<Vec<_>>();
   let mut tables = FALLBACKS
      .iter()
      .flat_map(|entries| {
         let last = (entries.len() - 1) * ENTRY + 16;
         slots
            .iter()
            .filter_map(move |slot| slot.checked_sub(last))
            .filter(|&table| is_table(table, entries))
            .map(|table| (table, entries.len()))
      })
      .collect::<Vec<_>>();
   tables.sort_unstable();
   tables.dedup();
   one("video fallback table", &tables)
}

/// A direct call and what its second and third arguments, the table and its
/// length, hold.
struct Check {
   site:   usize,
   callee: usize,
   table:  Val,
   len:    Val,
}

/// The direct calls in `funcs` whose second argument passes `keep`.
fn calls_passing<'ix>(
   ix: &'ix Index<'ix>,
   funcs: impl IntoIterator<Item = Func<'ix>>,
   keep: impl Fn(Val) -> bool,
) -> Found<Vec<Check>> {
   let table_arg = ix.isa.arg(1).ok_or("no register for the table")?;
   let len_arg = ix.isa.arg(2).ok_or("no register for the length")?;
   let mut checks = Vec::new();
   for func in funcs {
      flow::walk(ix.isa, &func.flat_steps(), |_, step, regs| {
         let Op::Call(callee) = step.op else {
            return;
         };
         let table = regs[usize::from(table_arg)];
         if keep(table) {
            checks.push(Check {
               site: step.at,
               callee,
               table,
               len: regs[usize::from(len_arg)],
            });
         }
      });
   }
   Ok(checks)
}

/// The branch before the clip pipeline's `vapostproc` lookup that skips it,
/// and the patch taking it always.
///
/// With Mesa's radeonsi, `vapostproc` fails every frame after the first with
/// `vaBeginPicture: invalid VASurfaceID` (build 2233), freezing the clip. A
/// failed lookup tests the returned pointer (`je` on x86, `cbz x0` on arm64)
/// and branches where the skip goes. arm64 loads the name in a stub the
/// builder calls.
pub fn va_scaler(ix: &Index<'_>) -> Found<CodePatch> {
   const BEFORE: usize = 4;
   const AFTER: usize = 6;
   const STUB: usize = 4 * 4;
   let mut sites = Vec::new();
   for text in ix.text(b"\0vapostproc\0") {
      for (site, _) in ix.loads_of(text + 1..text + 2) {
         sites.push(site);
         if let Some(stub) = ix.function(site).filter(|func| func.size() <= STUB) {
            sites.extend(ix.call_sites(stub.start));
         }
      }
   }
   let skips_lookup = |step: &Step| {
      match step.native {
         Native::X86(mnemonic) => mnemonic == Mnemonic::Jne,
         _ => matches!(step.op, Op::Branch(_)),
      }
   };
   let lookup_failed = |step: &Step| {
      match step.native {
         Native::X86(mnemonic) => mnemonic == Mnemonic::Je,
         Native::Arm64(insn) => {
            matches!(insn, Insn::Cbz {
               rt: 0,
               nonzero: false,
               ..
            })
         },
         Native::Thumb(_) => false,
      }
   };
   let mut skips = sites
      .into_iter()
      .filter_map(|site| {
         let steps = ix.function(site)?.steps();
         let at = steps.iter().position(|step| step.at == site)?;
         let skip = steps[at.saturating_sub(BEFORE)..at]
            .iter()
            .rfind(|step| skips_lookup(step))?;
         let fails = steps[at + 1..steps.len().min(at + 1 + AFTER)]
            .iter()
            .find(|step| lookup_failed(step))?;
         match (skip.op, fails.op) {
            (Op::Branch(target), Op::Branch(failed)) if target == failed => Some((skip.at, target)),
            _ => None,
         }
      })
      .collect::<Vec<_>>();
   skips.sort_unstable();
   skips.dedup();
   let (site, target) = one("VA scaler lookup", &skips)?;
   if ix.isa == Isa::Aarch64 {
      return CodePatch::at(ix, site, &arm64_b(site, target)?.to_le_bytes());
   }
   // `jne rel8` becomes `jmp rel8`, `jne rel32` a `nop` and `jmp rel32`.
   match ix.image.read(site, 2) {
      Some([0x75, _]) => CodePatch::at(ix, site, &[0xEB]),
      Some([0x0F, 0x85]) => CodePatch::at(ix, site, &[0x90, 0xE9]),
      _ => Err(format!("VA scaler branch at {site:#x} is no jne")),
   }
}
