# Proving Ground: Porting PatchWork

Most new programming languages brag about Fibonacci microbenchmarks and then collapse on real software. Lacon's first real-world proving ground is **forking and porting core engines of PatchWork**—a desktop AI video studio and timeline editor—slice by slice.

---

## Why PatchWork Tests Every Single Claim

A desktop AI video studio isn't a toy algorithm—it hits **all four hard dimensions** of modern software at once:

| PatchWork Subsystem | What It Demands | What Lacon Must Prove |
| :--- | :--- | :--- |
| **Video Frame Compositor & Export Renderer** | Real-time 60fps timeline scrubbing, blending, color grading, masks, audio mixing, GPU export | **Raw CPU + GPU speed:** faster export times, higher scrubbing FPS, lower RAM & GPU VRAM vs. original stack. |
| **Workflow Graph (`.nbflow`) & Timeline Engine** | Node dependency scheduling, approval gates, split/trim/duplicate, atomic turn-revert undo | **Zero-crash correctness & instant replay:** deterministic state transitions and zero borrow-checker friction for AI agents. |
| **Vault, Spend Caps & Plugins/Skills** | Strict isolation of API keys, hard spend caps, approval gates nothing can bypass | **Capability security:** compiler proves untrusted skills or edits cannot touch Vault keys or leak network calls. |
| **FFmpeg, OS Windowing & AI Model APIs** | Hardware video codecs (NVENC/VideoToolbox), desktop shell, cloud model calls | **Real-world interop:** seamless C/OS library calling without rewriting FFmpeg or Chrome. |

---

## Slice-by-Slice Porting Strategy

Rather than attempting a big-bang rewrite of the entire desktop GUI before the compiler matures, we run a controlled **vertical-slice experiment** inside a dedicated PatchWork fork:

1. **Audit & Baseline:** Inspect the local PatchWork repository, profile real bottlenecks (render/export latency, frame scrub FPS, memory footprint, graph execution), and lock baseline measurements.
2. **Select Slice #1:** Isolate one self-contained, high-impact engine (such as the **timeline compositor / frame render pipeline** or **workflow graph engine**) behind a clean C/FFI boundary.
3. **Build Lacon v0.1 Around Real Needs:** Implement the exact compact `.lc` compiler subset needed to compile Slice #1 down to native CPU + GPU machine code.
4. **Head-to-Head Agent Port & Benchmark:** Have the exact same off-the-shelf AI model port Slice #1 and measure:
   * **Runtime Speed:** Export seconds, scrubbing FPS, latency p50/p99
   * **Resource Efficiency:** Peak RAM, GPU VRAM, compiled binary size
   * **AI Compactness & Reliability:** Total tokens spent, compiler retry loops, and escaped bugs caught by sanitizers
5. **Expand Slice by Slice:** Replace additional engines inside the fork until the entire performance-critical core runs natively in Lacon.
