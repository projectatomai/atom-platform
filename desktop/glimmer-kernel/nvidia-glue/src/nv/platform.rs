//! Platform questions the RM asks about the machine.

use crate::bindings::*;

/// Gojira and every machine Glimmer targets so far is a desktop. (A laptop
/// port would read the SMBIOS chassis type here.)
#[unsafe(no_mangle)]
pub extern "C" fn nv_is_chassis_notebook() -> NvBool {
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn nv_acpi_is_battery_present() -> NvBool {
    0
}

/// S0ix (modern standby) is a laptop power state; not supported.
#[unsafe(no_mangle)]
pub extern "C" fn nv_platform_supports_s0ix() -> NvBool {
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn nv_s2idle_pm_configured() -> NvBool {
    0
}
