// SPDX-License-Identifier: MIT
//! Fills a buffer with a compute shader and checks every word on the CPU, with
//! new values each time. Plain Vulkan, nothing specific to Selene.
#[allow(
    dead_code,
    unused_imports,
    non_camel_case_types,
    non_snake_case,
    non_upper_case_globals,
    unsafe_op_in_unsafe_fn,
    clippy::all,
    clippy::restriction
)]
mod vk {
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../build/bindings/vulkan.rs"));
}
use std::ffi::CStr;
use std::process::ExitCode;
use std::ptr::{null, null_mut};
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use vk::*;

/// One MiB, in groups of 64 as in vkfill.comp.
const WORDS: u32 = 1 << 18;
const BYTES: u64 = WORDS as u64 * 4;
const TIMEOUT_NS: u64 = 10_000_000_000;
static SHADER: &[u8] = include_bytes!("vkfill.spv");

/// Call a Vulkan function, or fail with its name and result.
macro_rules! check {
    ($function:ident($($arg:expr),* $(,)?)) => {
        // SAFETY: every handle is live, and every pointer refers to a local
        // that outlives the call.
        match unsafe { $function($($arg),*) } {
            VK_SUCCESS => {}
            result => return Err(format!("FAIL {}: {result}", stringify!($function))),
        }
    };
}

/// What vkfill.comp writes at `index`.
fn expected(index: u32, seed: u32) -> u32 {
    let mut x = index ^ seed;
    x = (x ^ (x >> 16)).wrapping_mul(0x7feb_352d);
    x = (x ^ (x >> 15)).wrapping_mul(0x846c_a68b);
    x ^ (x >> 16)
}

fn main() -> ExitCode {
    let runs = match std::env::args().nth(1).as_deref() {
        None => Some(1000),
        Some("--loop") => None,
        Some(count) => match count.parse() {
            Ok(count) => Some(count),
            Err(_) => {
                println!("usage: vkfill.exe [runs | --loop]");
                return ExitCode::from(2);
            }
        },
    };
    match run(runs) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            println!("{message}");
            ExitCode::FAILURE
        }
    }
}

struct Gpu {
    device: VkDevice,
    queue: VkQueue,
    family: u32,
    memory: VkPhysicalDeviceMemoryProperties,
}

fn open() -> Result<Gpu, String> {
    let app =
        VkApplicationInfo { sType: VK_STRUCTURE_TYPE_APPLICATION_INFO, apiVersion: 1 << 22 | 1 << 12, ..zeroed() };
    let info =
        VkInstanceCreateInfo { sType: VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, pApplicationInfo: &app, ..zeroed() };
    let mut instance = null_mut();
    check!(vkCreateInstance(&info, null(), &mut instance));
    let (mut count, mut physical) = (1, null_mut());
    // With more than one GPU this returns VK_INCOMPLETE, which is a failure
    // here: the test VM has one.
    check!(vkEnumeratePhysicalDevices(instance, &mut count, &mut physical));
    if count == 0 {
        return Err("FAIL no Vulkan device".into());
    }
    let (mut properties, mut memory) = (zeroed::<VkPhysicalDeviceProperties>(), zeroed());
    let mut families = [zeroed::<VkQueueFamilyProperties>(); 16];
    let mut family_count = families.len() as u32;
    // SAFETY: each call fills in a local; the array has `family_count` entries.
    unsafe {
        vkGetPhysicalDeviceProperties(physical, &mut properties);
        vkGetPhysicalDeviceMemoryProperties(physical, &mut memory);
        vkGetPhysicalDeviceQueueFamilyProperties(physical, &mut family_count, families.as_mut_ptr());
    }
    // SAFETY: Vulkan promises a terminated name.
    println!("Device: {}", unsafe { CStr::from_ptr(properties.deviceName.as_ptr()) }.to_string_lossy());
    let compute = |f: &VkQueueFamilyProperties| f.queueFlags & VK_QUEUE_COMPUTE_BIT != 0;
    let family = families[..family_count as usize].iter().position(compute).ok_or("FAIL no compute queue")? as u32;

    let priority = 1.0;
    let queue_info = VkDeviceQueueCreateInfo {
        sType: VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
        queueFamilyIndex: family,
        queueCount: 1,
        pQueuePriorities: &priority,
        ..zeroed()
    };
    let info = VkDeviceCreateInfo {
        sType: VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO,
        queueCreateInfoCount: 1,
        pQueueCreateInfos: &queue_info,
        ..zeroed()
    };
    let (mut device, mut queue) = (null_mut(), null_mut());
    check!(vkCreateDevice(physical, &info, null(), &mut device));
    // SAFETY: the device was created with this queue.
    unsafe { vkGetDeviceQueue(device, family, 0, &mut queue) };
    Ok(Gpu { device, queue, family, memory })
}

/// All-zero Vulkan structures are valid: null handles, null pointers, no flags.
fn zeroed<T: Copy>() -> T {
    // SAFETY: only used for the plain C structures in this file.
    unsafe { std::mem::zeroed() }
}

/// The shader, and the layout shared by all buffers.
struct Program {
    set_layout: VkDescriptorSetLayout,
    layout: VkPipelineLayout,
    pipeline: VkPipeline,
}

fn program(gpu: &Gpu) -> Result<Program, String> {
    let code: Vec<u32> = SHADER.as_chunks().0.iter().map(|word| u32::from_le_bytes(*word)).collect();
    let info = VkShaderModuleCreateInfo {
        sType: VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
        codeSize: SHADER.len() as _,
        pCode: code.as_ptr(),
        ..zeroed()
    };
    let mut module = null_mut();
    check!(vkCreateShaderModule(gpu.device, &info, null(), &mut module));
    let binding = VkDescriptorSetLayoutBinding {
        descriptorType: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
        descriptorCount: 1,
        stageFlags: VK_SHADER_STAGE_COMPUTE_BIT as _,
        ..zeroed()
    };
    let info = VkDescriptorSetLayoutCreateInfo {
        sType: VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
        bindingCount: 1,
        pBindings: &binding,
        ..zeroed()
    };
    let mut set_layout = null_mut();
    check!(vkCreateDescriptorSetLayout(gpu.device, &info, null(), &mut set_layout));
    let constants = VkPushConstantRange { stageFlags: VK_SHADER_STAGE_COMPUTE_BIT as _, offset: 0, size: 4 };
    let info = VkPipelineLayoutCreateInfo {
        sType: VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
        setLayoutCount: 1,
        pSetLayouts: &set_layout,
        pushConstantRangeCount: 1,
        pPushConstantRanges: &constants,
        ..zeroed()
    };
    let mut layout = null_mut();
    check!(vkCreatePipelineLayout(gpu.device, &info, null(), &mut layout));
    let info = VkComputePipelineCreateInfo {
        sType: VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,
        stage: VkPipelineShaderStageCreateInfo {
            sType: VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
            stage: VK_SHADER_STAGE_COMPUTE_BIT,
            module,
            pName: c"main".as_ptr(),
            ..zeroed()
        },
        layout,
        ..zeroed()
    };
    let mut pipeline = null_mut();
    check!(vkCreateComputePipelines(gpu.device, null_mut(), 1, &info, null(), &mut pipeline));
    Ok(Program { set_layout, layout, pipeline })
}

/// A buffer in one memory type, with the commands and fence to fill it.
struct Target {
    kind: u32,
    flags: u32,
    words: *mut u32,
    set: VkDescriptorSet,
    commands: VkCommandBuffer,
    fence: VkFence,
}

fn target(gpu: &Gpu, program: &Program, kind: u32) -> Result<Option<Target>, String> {
    let info = VkBufferCreateInfo {
        sType: VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,
        size: BYTES,
        usage: VK_BUFFER_USAGE_STORAGE_BUFFER_BIT as _,
        ..zeroed()
    };
    let mut buffer = null_mut();
    check!(vkCreateBuffer(gpu.device, &info, null(), &mut buffer));
    let mut needs = zeroed::<VkMemoryRequirements>();
    // SAFETY: fills in a local.
    unsafe { vkGetBufferMemoryRequirements(gpu.device, buffer, &mut needs) };
    if needs.memoryTypeBits & 1 << kind == 0 {
        return Ok(None);
    }
    let info = VkMemoryAllocateInfo {
        sType: VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
        allocationSize: needs.size,
        memoryTypeIndex: kind,
        ..zeroed()
    };
    let (mut memory, mut address) = (null_mut(), null_mut());
    check!(vkAllocateMemory(gpu.device, &info, null(), &mut memory));
    check!(vkBindBufferMemory(gpu.device, buffer, memory, 0));
    check!(vkMapMemory(gpu.device, memory, 0, BYTES, 0, &mut address));

    let size = VkDescriptorPoolSize { type_: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, descriptorCount: 1 };
    let info = VkDescriptorPoolCreateInfo {
        sType: VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO,
        maxSets: 1,
        poolSizeCount: 1,
        pPoolSizes: &size,
        ..zeroed()
    };
    let (mut pool, mut set) = (null_mut(), null_mut());
    check!(vkCreateDescriptorPool(gpu.device, &info, null(), &mut pool));
    let info = VkDescriptorSetAllocateInfo {
        sType: VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO,
        descriptorPool: pool,
        descriptorSetCount: 1,
        pSetLayouts: &program.set_layout,
        ..zeroed()
    };
    check!(vkAllocateDescriptorSets(gpu.device, &info, &mut set));
    let range = VkDescriptorBufferInfo { buffer, offset: 0, range: BYTES };
    let write = VkWriteDescriptorSet {
        sType: VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET,
        dstSet: set,
        descriptorCount: 1,
        descriptorType: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
        pBufferInfo: &range,
        ..zeroed()
    };
    // SAFETY: one write that refers to live objects.
    unsafe { vkUpdateDescriptorSets(gpu.device, 1, &write, 0, null()) };

    let info = VkCommandPoolCreateInfo {
        sType: VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
        flags: VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT as _,
        queueFamilyIndex: gpu.family,
        ..zeroed()
    };
    let (mut pool, mut commands, mut fence) = (null_mut(), null_mut(), null_mut());
    check!(vkCreateCommandPool(gpu.device, &info, null(), &mut pool));
    let info = VkCommandBufferAllocateInfo {
        sType: VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
        commandPool: pool,
        commandBufferCount: 1,
        ..zeroed()
    };
    check!(vkAllocateCommandBuffers(gpu.device, &info, &mut commands));
    let info = VkFenceCreateInfo { sType: VK_STRUCTURE_TYPE_FENCE_CREATE_INFO, ..zeroed() };
    check!(vkCreateFence(gpu.device, &info, null(), &mut fence));
    let flags = gpu.memory.memoryTypes[kind as usize].propertyFlags;
    Ok(Some(Target { kind, flags, words: address.cast(), set, commands, fence }))
}

/// Fill the buffer once and compare all of it.
fn fill(gpu: &Gpu, program: &Program, target: &Target, seed: u32) -> Result<(), String> {
    // Whatever the shader fails to write is wrong afterwards.
    for i in 0..WORDS {
        // SAFETY: the mapping has WORDS words, and the GPU is idle.
        unsafe { target.words.add(i as usize).write_volatile(!expected(i, seed)) };
    }
    let info = VkCommandBufferBeginInfo {
        sType: VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
        flags: VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT as _,
        ..zeroed()
    };
    check!(vkBeginCommandBuffer(target.commands, &info));
    let barrier = VkMemoryBarrier {
        sType: VK_STRUCTURE_TYPE_MEMORY_BARRIER,
        srcAccessMask: VK_ACCESS_SHADER_WRITE_BIT as _,
        dstAccessMask: VK_ACCESS_HOST_READ_BIT as _,
        ..zeroed()
    };
    let bind = VK_PIPELINE_BIND_POINT_COMPUTE;
    let (compute, host) = (VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT as _, VK_PIPELINE_STAGE_HOST_BIT as _);
    // SAFETY: the command buffer is recording, and everything it names lives
    // until the process ends.
    unsafe {
        let c = target.commands;
        vkCmdBindPipeline(c, bind, program.pipeline);
        vkCmdBindDescriptorSets(c, bind, program.layout, 0, 1, &target.set, 0, null());
        vkCmdPushConstants(c, program.layout, VK_SHADER_STAGE_COMPUTE_BIT as _, 0, 4, (&raw const seed).cast());
        vkCmdDispatch(c, WORDS / 64, 1, 1);
        vkCmdPipelineBarrier(c, compute, host, 0, 1, &barrier, 0, null(), 0, null());
    }
    check!(vkEndCommandBuffer(target.commands));
    let submit = VkSubmitInfo {
        sType: VK_STRUCTURE_TYPE_SUBMIT_INFO,
        commandBufferCount: 1,
        pCommandBuffers: &target.commands,
        ..zeroed()
    };
    check!(vkQueueSubmit(gpu.queue, 1, &submit, target.fence));
    check!(vkWaitForFences(gpu.device, 1, &target.fence, 1, TIMEOUT_NS));
    check!(vkResetFences(gpu.device, 1, &target.fence));
    for i in 0..WORDS {
        // SAFETY: as above; the fence says that the GPU is done.
        let word = unsafe { target.words.add(i as usize).read_volatile() };
        if word != expected(i, seed) {
            let wanted = expected(i, seed);
            return Err(format!("FAIL seed {seed:#x} word {i}: {word:#010x}, expected {wanted:#010x}"));
        }
    }
    Ok(())
}

fn run(runs: Option<u32>) -> Result<(), String> {
    let gpu = open()?;
    let program = program(&gpu)?;
    let wanted = VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
    let mut targets = Vec::new();
    for kind in 0..gpu.memory.memoryTypeCount {
        if gpu.memory.memoryTypes[kind as usize].propertyFlags & wanted == wanted {
            targets.extend(target(&gpu, &program, kind)?);
        }
    }
    if targets.is_empty() {
        return Err("FAIL no usable memory type".into());
    }
    for target in &targets {
        let cached = target.flags & VK_MEMORY_PROPERTY_HOST_CACHED_BIT != 0;
        println!("Memory type {}: {}", target.kind, if cached { "cached" } else { "write-combined" });
    }
    // Different in every process and, by the odd step, in every run.
    let start = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |t| t.as_nanos() as u32);
    let clock = Instant::now();
    for (i, target) in (0u32..).zip(targets.iter().cycle()) {
        if runs == Some(i) {
            break;
        }
        fill(&gpu, &program, target, start.wrapping_add(i.wrapping_mul(0x9e37_79b9)))?;
        if i == 0 {
            println!("First run correct");
        }
    }
    let runs = runs.unwrap_or(0);
    println!("PASS {runs} runs of {WORDS} words in {} ms, every word correct", clock.elapsed().as_millis());
    // Windows and the driver clean up everything else, which is also a test.
    Ok(())
}
