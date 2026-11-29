# SPDX-License-Identifier: Apache-2.0
# Additive product. Leave the upstream Cuttlefish device and secure
# platform defaults intact. Do not overlay user provisioning flags.
$(call inherit-product, device/google/cuttlefish/vsoc_x86_64_only/phone/aosp_cf.mk)

PRODUCT_NAME := atom_cf_x86_64_phone
PRODUCT_BRAND := ProjectATOM
PRODUCT_MANUFACTURER := Project ATOM
PRODUCT_MODEL := Project ATOM Virtual Phone

# Do not add GMS, Play, Apple or any mandatory account provider. Settings,
# AccountManager, local users, screen locks, Keystore and package verification
# remain Android platform facilities, independent of a remote account.
