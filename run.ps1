param(
    [switch]$BuildOnly
)

$ErrorActionPreference = "Stop"
$BASE_FLAGS = "-C relocation-model=static -C target-feature=-mmx,-sse,-sse2,-sse3,-ssse3,-sse4.1,-sse4.2,-avx,-avx2,+soft-float"

Write-Host "[1/4] Building Kernel..." -ForegroundColor Cyan
$env:RUSTFLAGS = "-C code-model=kernel $BASE_FLAGS"
cargo build -p kernel --target x86_64-unknown-none --release
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

Write-Host "[2/4] Building User-Space Services..." -ForegroundColor Cyan
$env:RUSTFLAGS = $BASE_FLAGS
cargo build -p init -p vfs_server -p net_server -p kbd_drv -p shell --target x86_64-unknown-none --release
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

Write-Host "[3/4] Packaging initrd.tar & Building UEFI Bootloader..." -ForegroundColor Cyan
New-Item -ItemType Directory -Force -Path build_initrd | Out-Null
Copy-Item target\x86_64-unknown-none\release\init build_initrd\init
Copy-Item target\x86_64-unknown-none\release\vfs_server build_initrd\vfs_server
Copy-Item target\x86_64-unknown-none\release\net_server build_initrd\net_server
Copy-Item target\x86_64-unknown-none\release\kbd_drv build_initrd\kbd_drv
Copy-Item target\x86_64-unknown-none\release\shell build_initrd\shell
"Diploma Microkernel OS on Rust (x86_64) - VFS Initrd Test File!" | Out-File -Encoding ascii build_initrd\readme.txt

tar --format=ustar -cf build_initrd\initrd.tar -C build_initrd init vfs_server net_server kbd_drv shell readme.txt
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$env:RUSTFLAGS = ""
cargo build -p boot --target x86_64-unknown-uefi --release
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
$env:RUSTFLAGS = $null

if (Test-Path "esp") { Remove-Item -Recurse -Force "esp" }
New-Item -ItemType Directory -Force -Path esp\EFI\BOOT | Out-Null
Copy-Item target\x86_64-unknown-uefi\release\boot.efi esp\EFI\BOOT\BOOTX64.EFI
Copy-Item target\x86_64-unknown-none\release\kernel esp\kernel.elf

if ($BuildOnly) {
    Write-Host "Build completed successfully." -ForegroundColor Green
    exit 0
}

Write-Host "[4/4] Starting QEMU..." -ForegroundColor Green
qemu-system-x86_64 `
  -machine q35 `
  -m 512M `
  -netdev user,id=net0 `
  -device virtio-net-pci,netdev=net0,mac=52:54:00:12:34:56 `
  -bios OVMF.fd `
  -drive format=raw,file=fat:rw:esp `
  -serial stdio `
  -no-reboot `
  -d cpu_reset
