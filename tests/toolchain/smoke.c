/* Proves the Linux cross-build can produce a loadable kernel driver.
 * It includes the display miniport headers so header problems show up here. */
#include <ntddk.h>
#include <dispmprt.h>

DRIVER_INITIALIZE DriverEntry;
static DRIVER_UNLOAD SmokeUnload;

static VOID SmokeUnload(PDRIVER_OBJECT DriverObject)
{
    UNREFERENCED_PARAMETER(DriverObject);
}

NTSTATUS DriverEntry(PDRIVER_OBJECT DriverObject, PUNICODE_STRING RegistryPath)
{
    UNREFERENCED_PARAMETER(RegistryPath);
    DriverObject->DriverUnload = SmokeUnload;
    DbgPrintEx(DPFLTR_IHVDRIVER_ID, DPFLTR_ERROR_LEVEL, "selene-smoke: loaded, sizeof(DXGKRNL_INTERFACE)=%Iu\n",
               sizeof(DXGKRNL_INTERFACE));
    return STATUS_SUCCESS;
}
