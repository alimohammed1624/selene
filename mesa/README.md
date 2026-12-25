# Mesa patches

Selene's Windows Vulkan driver is Mesa's Venus driver plus these patches.
`scripts/build-mesa.sh` applies them in order to the upstream commit in `BASE`
and builds `vulkan_virtio.dll` and its ICD manifest.

| Patch | Origin | Purpose |
|---|---|---|
| 0001 | MR !47356, `eaf92adcbf15` | Restores the directory for Microsoft's WDK headers |
| 0002 | MR !47356, `70501770963c` | D3DKMT helper library |
| 0003 | MR !47356, `0e5512bcbbc7` | Windows renderer backend for Venus |
| 0004 | MR !47356, `1daf576da770` | Software presentation through GDI |
| 0005 | Selene | Uses `include/selene_wddm.h` and refuses adapters that are not Selene's |
| 0006 | Selene | Removes a variable-length array that clang rejects |
| 0007 | Selene | Makes finite fence waits time out |
| 0008 | Selene | Reports a lost device instead of success after Windows resets the GPU |
| 0009 | Selene | Presents from the calling thread, which fixes a race that lost the device in every DXVK and vkd3d-proton program |
| 0010 | Selene | Waits for the GPU and copies frames on a thread of its own, at most once per desktop refresh; adds present_wait |
| 0011 | Selene | Compiles pipelines on the calling thread's ring, so that compiling does not hold up drawing |
| 0012 | Selene | Gives each Vulkan queue its own Windows hardware queue |
| 0013 | Selene | Sends descriptor copies in batches instead of one command each |
| 0014 | Selene | Sleeps for microseconds instead of up to 16 ms while waiting for the host |

[Merge request !47356](https://gitlab.freedesktop.org/mesa/mesa/-/merge_requests/47356)
is by anonymix007 and is not merged. Patches 0001 to 0004 are unmodified and
keep the author's credit and MIT notices.

## Excluded on purpose

The merge request's commit `7d02b10e3d44` adds
`src/virtio/virtio-gpu/virtio_wddm_uapi.h`, which comes from an AGPL-3.0
project and has no licence notice. It is not here, and nobody working on
Selene should open it. `include/selene_wddm.h` replaces it with an original
layout. Names match those the MIT-licensed renderer uses; the two layouts are
not compatible, so this driver only works with Selene's kernel driver.

The build script copies in `selene_wddm.h` and three Microsoft headers. The
Microsoft headers are not redistributed.

## Licence

The patches are MIT, like the files they change. See Mesa's
[licence page](https://docs.mesa3d.org/license.html).

## Updating

Apply the series to a Mesa checkout with `git am`, edit or rebase the commits,
then replace the files here:

    git format-patch --zero-commit --no-signature -o <selene>/mesa <base>

To take a newer version of the merge request, cherry-pick its commits by hash
and skip the one above. Do not merge the branch or view its full diff.
