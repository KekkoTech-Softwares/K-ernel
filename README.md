# K-ernel

A 64-bit kernel for x86-64 and ARMv8 written from scratch, in Rust.
Un kernel a 64 bit per x86-64 e ARMv8 scritto da zero, in Rust.

**[kekko.tech/k-ernel](https://kekko.tech/k-ernel)**

**[English](#english) · [Italiano](#italiano)**

---

## English

K-ernel is an operating-system kernel written from scratch. The goal is a
secure and fast kernel for PCs and servers, with Rust wherever a mistake would
be a memory bug. It is **pre-alpha** (version 0.6.0, "Leonardo"): not usable
for real work yet.

It uses no standard library: the code runs *freestanding*, with no operating
system beneath it. On x86-64 it boots through GRUB and the Multiboot standard, on
ARM through the Linux boot protocol, which QEMU and U-Boot speak; either way it
takes the machine to the 64-bit mode it wants by itself.

The tree is split between architecture-independent code (`kernel/`) and
machine-specific code (`arch/<arch>/`): the memory manager, page tables included,
is the same on both machines. The former 32-bit (i686) port has been removed and
lives on in the git history.

### Status

The kernel runs in the upper half of a 64-bit address space, on page tables of its
own where no page is both writable and executable. A null pointer or a stack that
runs out is a fault, and an unhandled fault is a register dump and a halt. It
hands out all the RAM the machine declares, one 4 KiB frame or one contiguous run
at a time, and keeps time at 100 Hz. Every boot runs a self-test suite that asks
the hardware what it actually loaded, and tries what must not work.

|                | x86-64                         | ARMv8-A (aarch64)                  |
| -------------- | ------------------------------ | ---------------------------------- |
| Boot           | GRUB, BIOS or UEFI             | Linux boot protocol, from EL1 or EL2 |
| Memory map     | from Multiboot 2               | from the device tree               |
| Interrupts     | 8259A                          | GICv3                              |
| Timer          | local APIC, or 8254            | generic timer                      |
| Output         | VGA text or pixels, COM1       | PL011                              |
| Input          | PS/2 and USB keyboards, COM1   | USB keyboards, PL011               |
| Tried on       | QEMU, an ASUS X540LA           | QEMU `virt`, also on an Apple M5   |

On the X540LA, a laptop with a Core i3-5005U, it started from a USB stick through
UEFI on 28 December 2026: 254 + 51 self tests passed, keyboard included. On the M5
the processor is real, the devices are still emulated: no complete ARM machine has
been tried yet.

- [x] **Phase 0** — development environment (cross-compiled toolchain)
- [x] **Phase 1** — boot via GRUB/Multiboot, VGA and serial output
- [x] **Phase 2** — GDT and TSS (segmentation)
- [x] **Phase 3** — exceptions and hardware interrupts, timer, keyboard
- [ ] **Phase 4** — memory management (physical allocator, paging with W^X and heap done; page-fault handling next)
- [ ] **Phase 5** — multitasking (preemptive tasks and isolated user programs done)
- [ ] **Phase 6** — drivers and filesystem (files can be read from FAT32, exFAT and NTFS, on SATA and NVMe disks and USB sticks)

### Requirements

On a PC the kernel needs an **x86-64 CPU with no-execute support**; on an older one
it stops at boot with a message. On ARM it needs a 64-bit CPU, a GICv3 and a PL011
serial port.

To build it, the only requirement on the host machine is **Docker**: the project
ships an image with the whole toolchain, namely `rustc` 1.101.0 with its own
linker, GNU binutils, GNU Make, GDB, QEMU for both machines, and GRUB with
`xorriso` for building bootable ISOs.

> **Note for Apple Silicon (and other ARM machines)**
> The image is pinned to `linux/amd64` because `grub-pc-bin`, which holds the
> x86 BIOS boot images, does not exist for ARM. Docker runs it under emulation.
> The first run downloads and builds the image; later ones reuse the layer
> cache.

### Build

All the work happens **inside the container**. The script opens a shell with
the project mounted at `/kernel`, building the image on first run:

```sh
./docker/run.sh
```

From there, inside the container:

```sh
make            # builds the kernel to build/x86_64/kernel.elf
make image      # generates what the machine boots: here, build/x86_64/k-ernel.iso
make run        # boots the kernel in QEMU
```

Everything is for x86-64 unless told otherwise. For ARM, add `ARCH=aarch64`:

```sh
make ARCH=aarch64 run
```

Edits made by the editor on the host are visible in the container immediately:
no need to rebuild the image or reopen the shell.

### Running the kernel

| Command        | What it does                                                   |
| -------------- | -------------------------------------------------------------- |
| `make run`     | Boots QEMU with no graphical window; serial output arrives straight in the terminal. |
| `make run-vga` | Shows the real VGA screen rendered in the terminal; serial goes to `build/x86_64/serial.log`. x86-64 only. |
| `make debug`   | Boots QEMU halted, waiting for GDB on port 1234.               |
| `make clean`   | Removes all build artifacts.                                   |

To quit QEMU: `Ctrl-C`.

The `Ctrl-A` `X` sequence documented in many guides does **not** work here: it
is QEMU's multiplexer escape, active only when the monitor and the serial port
share one channel (as with `-nographic`). With `-serial stdio` the serial port
has the terminal to itself and `Ctrl-C` reaches QEMU as a plain SIGINT.

#### On the CPU of a Mac

An Apple Silicon Mac can run the ARM kernel on its own processor instead of
emulating one. This needs QEMU on the host (`brew install qemu`); the build stays
in the container:

```sh
docker build --platform linux/amd64 -t k-ernel-toolchain docker
docker run --rm --platform linux/amd64 -v "$PWD":/kernel k-ernel-toolchain make ARCH=aarch64 image
qemu-system-aarch64 -accel hvf -cpu host -M virt,gic-version=3 \
    -kernel build/aarch64/kernel.img -display none -serial stdio
```

#### Debugging with GDB

Run `make debug` in one terminal, then open a second shell in the container
(`docker exec -it <container> bash`) and attach:

```sh
gdb-multiarch build/x86_64/kernel.elf -ex 'target remote :1234' -ex 'break kernel_main' -ex continue
```

### Project layout

```
arch/x86_64/boot.s    Multiboot 2 header, checks on the CPU, boot page tables, jump to 64-bit
arch/x86_64/linker.ld Memory layout: loaded at 1 MiB, linked in the upper half
arch/x86_64/mod.rs    Root of the machine layer: what the rest of the kernel may ask of it
arch/x86_64/io.rs     Port I/O (inb/outb)
arch/x86_64/serial.rs COM1 serial port driver, used for logs
arch/x86_64/vga.rs    80x25 terminal on the VGA text buffer at physical 0xB8000
arch/x86_64/gdt.rs    GDT, TSS and the interrupt stacks
arch/x86_64/idt.rs    IDT, entry stubs, dispatcher and register dump
arch/x86_64/pic.rs    8259A pair: remapped off the exception vectors, masks, EOI
arch/x86_64/framebuffer.rs  The same terminal in pixels, for UEFI (font: GNU Unifont)
arch/x86_64/apic.rs   Timer inside the CPU: 100 Hz
arch/x86_64/pit.rs    64-bit tick counter, waits, and the 8254 for who has no APIC
arch/x86_64/acpi.rs   Turning the machine off
arch/x86_64/keyboard.rs PS/2 keyboard
arch/x86_64/paging.rs What the bits of a page table entry mean
arch/x86_64/speculation.rs  Against Meltdown and Spectre: programs run on tables without the kernel
arch/x86_64/probe.rs  Touches an address to see whether it faults, for the self tests
arch/x86_64/tests.rs  Self tests that read the machine state back from the CPU
arch/aarch64/boot.s   Image header, descent from EL2, boot page tables, MMU on
arch/aarch64/vectors.s Exception vectors, with a check that there is stack left
arch/aarch64/exception.rs Dispatcher and register dump
arch/aarch64/gic.rs   GICv3 interrupt controller
arch/aarch64/timer.rs Generic timer: 100 Hz
arch/aarch64/serial.rs PL011 serial port driver
arch/*/config.mk      What the build does differently on each machine
kernel/main.rs        Root of the crate and kernel_main, the generic entry point
kernel/console.rs     Formatted output, colours, output channels
kernel/panic.rs       The last words of a kernel that cannot go on
kernel/input.rs       What is typed, from the keyboard or from a serial port
kernel/ktest.rs       Boot-time self-test runner
kernel/version.rs     Name and version
kernel/multiboot.rs   Memory map and screen of a PC: untrusted input, every length checked
kernel/fdt.rs         Device tree of an ARM machine: untrusted input as well
kernel/device.rs      What drivers share: registers, memory for devices, waiting
kernel/pci.rs         Finds the devices, and where their registers are
kernel/disk.rs        The disks, whatever they are attached to. Read only
kernel/ahci.rs        SATA disks
kernel/nvme.rs        NVMe disks
kernel/xhci.rs        The USB controller
kernel/usb.rs         What is plugged into it: keyboards and sticks, untrusted input
kernel/keyboard.rs    From keys to characters, US and Italian layouts
kernel/volume.rs      Partitions, and the letters of the drives: D:, E: and so on
kernel/files.rs       What every file system offers: paths, directories, contents
kernel/fat.rs         Files in FAT32: untrusted input too. Read only
kernel/exfat.rs       The same for exFAT
kernel/ntfs.rs        The same for NTFS, the disks of Windows
kernel/mm/pmm.rs      Physical memory manager: a bitmap, one bit per 4 KiB frame
kernel/mm/paging.rs   Page tables, common to the two machines
kernel/mm/heap.rs     Dynamic memory, behind Box, Vec and the others
kernel/lock.rs        Data shared with interrupt handlers
kernel/elf.rs         Program files, read as untrusted input
kernel/mm/space.rs    The memory of one program
kernel/program.rs     The programs that travel inside the kernel
kernel/syscall.rs     What programs can ask for
user/                 The programs, and their side of the system calls
kernel/shell.rs       The prompt and its commands
kernel/ui.rs          The table at the top and the pages behind Tab
kernel/task.rs        Kernel tasks and the scheduler: round robin, 10 ms each
kernel/**/*_test.rs   Self tests, broken maps and forbidden accesses included
easter-egg/           The first C files of the kernel, as they were written
grub.cfg              GRUB menu entry to boot the kernel
Makefile              Build and QEMU launch
docker/               Toolchain image
```

`kernel/` is machine-independent; `arch/<arch>/` is everything specific to a
machine. The submodules of the machine layer are private Rust modules, so the
rest of the crate cannot reach a port or a descriptor by mistake. This is the
seam that made the ARM port cheap, and will do the same for RISC-V.

### Why these choices

**Rust, all of it.** A kernel spends its time on raw memory, where a mistake is
silent until it is a security hole. `unsafe` stays at the edges, where it touches
registers, ports and raw pointers, and each use says why it is sound; everything
else is checked by the compiler, and overflow checks stay on in optimised builds.
The kernel is `no_std` and has no external crates. The C it started from is in
`easter-egg/`.

**GRUB instead of a custom bootloader.** Writing a bootloader is a project of
its own, full of legacy detail (real mode, BIOS, the A20 gate) that would eat
weeks before touching the kernel. GRUB loads the kernel, switches to protected
mode and hands over the memory map. A custom bootloader stays a possible
separate project.

**Loaded at 1 MiB, run in the upper half.** On a PC, below that mark memory is taken by
legacy structures: BIOS interrupt vectors, the BIOS data area, video buffers,
ROMs. 1 MiB is the first genuinely free address. The kernel is linked at
`0xFFFFFFFF80000000`, which leaves the lower half of the address space to
future programs.

**The serial port as a log channel.** The VGA text buffer is handy but
ephemeral: 80x25 characters and no history. QEMU can redirect the serial port
to the terminal, giving a scrollable, persistent log — indispensable once
interrupt debugging starts.

### License

Distributed under the **GNU General Public License, version 2** (GPL-2.0-only):
you may use, study, modify and redistribute the code, but derivative works must
be released under the same license and with source available. The full text is
in the [LICENSE](LICENSE) file.

The GPL-2.0 choice is deliberate and forward-looking: a long-term goal of the
project is to reuse existing Linux drivers (which are GPLv2) through a
compatibility layer. A GPLv2-compatible core avoids a license conflict at that
point.

The image also holds work by others: the core libraries of Rust (MIT or Apache-2.0) and,
on x86-64, letters from GNU Unifont (GPL-2.0-or-later) and GNU GRUB (GPL-3.0-or-later),
which starts the kernel and is not part of it. `version` lists them.

Every source file carries an [SPDX](https://spdx.dev/) identifier at the top,
so the license stays attached to each file even when extracted from the
project.

Created and maintained by **KekkoTech Softwares**.
Copyright © 2026 KekkoTech Softwares.

---

## Italiano

K-ernel è un kernel di sistema operativo scritto da zero. L'obiettivo è un
kernel per PC e server, sicuro e veloce, con Rust ovunque un errore sarebbe un
bug di memoria. È in **pre-alpha** (versione 0.6.0, "Leonardo"): non è ancora
utilizzabile per lavoro vero.

Non usa alcuna libreria standard: il codice gira *freestanding*, senza nessun
sistema operativo sotto. Su x86-64 si avvia con GRUB e lo standard Multiboot, su
ARM con il protocollo di boot di Linux, che QEMU e U-Boot conoscono; in entrambi i
casi porta da sé la macchina nella modalità a 64 bit che gli serve.

Il codice è diviso fin da subito tra la parte indipendente dall'architettura
(`kernel/`) e quella specifica della macchina (`arch/<arch>/`): il gestore della
memoria, page table comprese, è lo stesso sulle due macchine. Il precedente port a
32 bit (i686) è stato rimosso e resta nella storia di git.

### Stato

Il kernel gira nella metà alta di uno spazio di indirizzi a 64 bit, su page table
proprie in cui nessuna pagina è insieme scrivibile ed eseguibile. Un puntatore
nullo o uno stack esaurito sono un fault, e un fault non gestito è un dump dei
registri e un arresto. Assegna tutta la RAM che la macchina dichiara, a frame da
4 KiB singoli o contigui, e tiene il tempo a 100 Hz. A ogni avvio gira una suite
di self test che chiede all'hardware cosa ha caricato davvero, e prova ciò che non
deve funzionare.

|                | x86-64                         | ARMv8-A (aarch64)                  |
| -------------- | ------------------------------ | ---------------------------------- |
| Boot           | GRUB, BIOS or UEFI             | protocollo di Linux, da EL1 o EL2  |
| Memory map     | da Multiboot 2                 | dal device tree                    |
| Interrupt      | 8259A                          | GICv3                              |
| Timer          | local APIC, or 8254            | timer generico                     |
| Output         | testo VGA o pixel, COM1        | PL011                              |
| Input          | tastiere PS/2 e USB, COM1      | tastiere USB, PL011                |
| Provato su     | QEMU, un ASUS X540LA           | QEMU `virt`, anche su un Apple M5  |

Sull'X540LA, un portatile con un Core i3-5005U, è partito da una chiavetta USB con
UEFI il 28 dicembre 2026: 254 + 51 self test superati, tastiera compresa. Sull'M5 il
processore è vero, i dispositivi sono ancora emulati: nessuna macchina ARM completa è
ancora stata provata.

- [x] **Fase 0** — ambiente di sviluppo (toolchain cross-compilata)
- [x] **Fase 1** — boot via GRUB/Multiboot, output VGA e seriale
- [x] **Fase 2** — GDT e TSS (segmentazione)
- [x] **Fase 3** — eccezioni e interrupt hardware, timer, tastiera
- [ ] **Fase 4** — gestione della memoria (allocatore fisico, paging con W^X e heap fatti; poi la gestione dei page fault)
- [ ] **Fase 5** — multitasking (task con prelazione e programmi utente isolati fatti)
- [ ] **Fase 6** — driver e filesystem (si leggono i file in FAT32, exFAT e NTFS, su dischi SATA e NVMe e chiavette USB)

### Requisiti

Su PC il kernel richiede una **CPU x86-64 con supporto no-execute**; su una più
vecchia il boot si ferma con un messaggio. Su ARM servono una CPU a 64 bit, un
GICv3 e una porta seriale PL011.

Per compilarlo, l'unico requisito sulla macchina host è **Docker**: il progetto
include un'immagine con tutta la toolchain, cioè `rustc` 1.101.0 con il
suo linker, GNU binutils, GNU Make, GDB, QEMU per entrambe le macchine, e GRUB con
`xorriso` per generare le ISO avviabili.

> **Nota per Apple Silicon (e altre macchine ARM)**
> L'immagine è forzata a `linux/amd64` perché `grub-pc-bin`, che contiene le
> immagini di boot per BIOS x86, non esiste per ARM. Docker la esegue in
> emulazione. Il primo avvio scarica e costruisce l'immagine; i successivi
> riusano la cache dei layer.

### Build

Tutto il lavoro avviene **dentro il container**. Lo script apre una shell con
il progetto montato in `/kernel`, costruendo l'immagine al primo avvio:

```sh
./docker/run.sh
```

Da lì in poi, dentro il container:

```sh
make            # compila il kernel in build/x86_64/kernel.elf
make image      # genera ciò che la macchina avvia: qui build/x86_64/k-ernel.iso
make run        # avvia il kernel in QEMU
```

Tutto vale per x86-64 se non si dice altro. Per ARM si aggiunge `ARCH=aarch64`:

```sh
make ARCH=aarch64 run
```

Le modifiche ai file fatte dall'editor sulla macchina host sono visibili subito
nel container: non serve ricostruire l'immagine né riaprire la shell.

### Eseguire il kernel

| Comando        | Cosa fa                                                        |
| -------------- | -------------------------------------------------------------- |
| `make run`     | Avvia QEMU senza finestra grafica; l'output della porta seriale arriva direttamente nel terminale. |
| `make run-vga` | Mostra il vero schermo VGA renderizzato nel terminale; la seriale finisce in `build/x86_64/serial.log`. Solo x86-64. |
| `make debug`   | Avvia QEMU in pausa, in attesa di GDB sulla porta 1234.        |
| `make clean`   | Rimuove tutti gli artefatti di build.                          |

Per uscire da QEMU: `Ctrl-C`.

La sequenza `Ctrl-A` `X` documentata in molte guide qui **non** funziona: è
l'escape del multiplexer di QEMU, attivo solo quando il monitor e la porta
seriale condividono lo stesso canale (come con `-nographic`). Con
`-serial stdio` la seriale ha il terminale per sé e `Ctrl-C` arriva a QEMU come
un normale SIGINT.

#### Sulla CPU di un Mac

Un Mac con Apple Silicon può far girare il kernel ARM sul proprio processore,
invece di emularne uno. Serve QEMU sull'host (`brew install qemu`); la build resta
nel container:

```sh
docker build --platform linux/amd64 -t k-ernel-toolchain docker
docker run --rm --platform linux/amd64 -v "$PWD":/kernel k-ernel-toolchain make ARCH=aarch64 image
qemu-system-aarch64 -accel hvf -cpu host -M virt,gic-version=3 \
    -kernel build/aarch64/kernel.img -display none -serial stdio
```

#### Debug con GDB

Avvia `make debug` in un terminale, poi apri una seconda shell nel container
(`docker exec -it <container> bash`) e collegati:

```sh
gdb-multiarch build/x86_64/kernel.elf -ex 'target remote :1234' -ex 'break kernel_main' -ex continue
```

### Struttura del progetto

```
arch/x86_64/boot.s    Header Multiboot 2, controlli sulla CPU, page table di boot, salto a 64 bit
arch/x86_64/linker.ld Layout di memoria: caricato a 1 MiB, linkato nella metà alta
arch/x86_64/mod.rs    Radice del livello macchina: cosa il resto del kernel può chiedergli
arch/x86_64/io.rs     Port I/O (inb/outb)
arch/x86_64/serial.rs Driver della porta seriale COM1, usata per i log
arch/x86_64/vga.rs    Terminale 80x25 sul VGA text buffer, all'indirizzo fisico 0xB8000
arch/x86_64/gdt.rs    GDT, TSS e gli stack di interrupt
arch/x86_64/idt.rs    IDT, stub di ingresso, dispatcher e dump dei registri
arch/x86_64/pic.rs    Coppia 8259A: rimappata fuori dai vettori delle eccezioni, maschere, EOI
arch/x86_64/framebuffer.rs  Lo stesso terminale in pixel, per UEFI (font: GNU Unifont)
arch/x86_64/apic.rs   Timer dentro la CPU: 100 Hz
arch/x86_64/pit.rs    Contatore di tick a 64 bit, attese, e l'8254 per chi non ha APIC
arch/x86_64/acpi.rs   Spegnimento della macchina
arch/x86_64/keyboard.rs Tastiera PS/2
arch/x86_64/paging.rs Che cosa significano i bit di una voce delle page table
arch/x86_64/speculation.rs  Contro Meltdown e Spectre: i programmi girano su tabelle senza il kernel
arch/x86_64/probe.rs  Tocca un indirizzo per vedere se dà un fault, per i self test
arch/x86_64/tests.rs  Self test che rileggono dalla CPU lo stato della macchina
arch/aarch64/boot.s   Header dell'immagine, discesa da EL2, page table di boot, MMU
arch/aarch64/vectors.s Vettori delle eccezioni, con il controllo che resti stack
arch/aarch64/exception.rs Dispatcher e dump dei registri
arch/aarch64/gic.rs   Controllore degli interrupt GICv3
arch/aarch64/timer.rs Timer generico: 100 Hz
arch/aarch64/serial.rs Driver della porta seriale PL011
arch/*/config.mk      Che cosa cambia nella build da una macchina all'altra
kernel/main.rs        Radice del crate e kernel_main, il punto d'ingresso generico
kernel/console.rs     Output formattato, colori, canali di output
kernel/panic.rs       Le ultime parole di un kernel che non può continuare
kernel/input.rs       Ciò che si scrive, dalla tastiera o da una seriale
kernel/ktest.rs       Esecuzione dei self test al boot
kernel/version.rs     Nome e versione
kernel/multiboot.rs   Memory map e schermo di un PC: input non fidato, ogni lunghezza verificata
kernel/fdt.rs         Device tree di una macchina ARM: anche questo non fidato
kernel/device.rs      Ciò che i driver condividono: registri, memoria per i dispositivi, attese
kernel/pci.rs         Trova i dispositivi, e dove sono i loro registri
kernel/disk.rs        I dischi, comunque siano collegati. In sola lettura
kernel/ahci.rs        Dischi SATA
kernel/nvme.rs        Dischi NVMe
kernel/xhci.rs        Il controller USB
kernel/usb.rs         Ciò che ci si collega: tastiere e chiavette, input non fidato
kernel/keyboard.rs    Dai tasti ai caratteri, layout US e italiano
kernel/volume.rs      Partizioni, e le lettere delle unità: D:, E: e così via
kernel/files.rs       Ciò che ogni file system offre: percorsi, cartelle, contenuti
kernel/fat.rs         File in FAT32: anche questi non fidati. In sola lettura
kernel/exfat.rs       Lo stesso per exFAT
kernel/ntfs.rs        Lo stesso per NTFS, i dischi di Windows
kernel/mm/pmm.rs      Gestore della memoria fisica: una bitmap, un bit per frame da 4 KiB
kernel/mm/paging.rs   Page table, comuni alle due macchine
kernel/mm/heap.rs     Memoria dinamica, dietro a Box, Vec e gli altri
kernel/lock.rs        Dati condivisi con i gestori di interrupt
kernel/elf.rs         File dei programmi, letti come input non fidato
kernel/mm/space.rs    La memoria di un programma
kernel/program.rs     I programmi che viaggiano dentro il kernel
kernel/syscall.rs     Ciò che i programmi possono chiedere
user/                 I programmi, e il loro lato delle chiamate di sistema
kernel/shell.rs       Il prompt e i suoi comandi
kernel/ui.rs          La tabella in alto e le pagine dietro a Tab
kernel/task.rs        Task del kernel e scheduler: a turno, 10 ms ciascuno
kernel/**/*_test.rs   Self test, comprese mappe malformate e accessi vietati
easter-egg/           I primi file C del kernel, così come furono scritti
grub.cfg              Voce di menu di GRUB per avviare il kernel
Makefile              Build e avvio di QEMU
docker/               Immagine con la toolchain
```

`kernel/` è indipendente dalla macchina; `arch/<arch>/` è tutto ciò che è
specifico di una macchina. I sottomoduli del livello macchina sono moduli Rust
privati, quindi il resto del crate non può raggiungere una porta o un
descrittore per sbaglio. È questa la cucitura che ha reso economico il port
per ARM, e farà lo stesso per RISC-V.

### Perché queste scelte

**Rust, tutto quanto.** Un kernel lavora di continuo sulla memoria grezza, dove
un errore resta silenzioso finché non diventa una falla. `unsafe` resta ai bordi,
dove si toccano registri, porte e puntatori grezzi, e ogni uso dice perché è
corretto; il resto lo controlla il compilatore, e i controlli di overflow restano
attivi anche nelle build ottimizzate. Il kernel è `no_std` e non ha crate
esterni. Il C da cui è partito è in `easter-egg/`.

**GRUB invece di un bootloader custom.** Scrivere un bootloader è un progetto a
sé, pieno di dettagli legacy (real mode, BIOS, gate A20) che ruberebbero
settimane prima ancora di toccare il kernel. GRUB carica il kernel, lo mette in
protected mode e gli passa la memory map. Un bootloader custom resta un
possibile progetto separato.

**Caricato a 1 MiB, eseguito nella metà alta.** Su un PC, sotto quella soglia la memoria
è occupata da strutture legacy: vettori di interrupt del BIOS, area dati BIOS,
buffer video, ROM. 1 MiB è il primo indirizzo davvero libero. Il kernel è
linkato a `0xFFFFFFFF80000000`, così la metà bassa dello spazio di indirizzi
resta ai futuri programmi.

**La porta seriale come canale di log.** Il VGA text buffer è comodo ma
effimero: 80x25 caratteri e nessuno storico. QEMU può redirigere la seriale sul
terminale, ottenendo un log scrollabile e persistente — indispensabile quando
si passa al debug degli interrupt.

### Licenza

Distribuito sotto **GNU General Public License, versione 2** (GPL-2.0-only):
puoi usare, studiare, modificare e ridistribuire il codice, ma le opere
derivate devono essere rilasciate sotto la stessa licenza e con il sorgente
disponibile. Il testo completo è nel file [LICENSE](LICENSE).

La scelta della GPL-2.0 è deliberata e guarda avanti: un obiettivo di lungo
termine del progetto è riusare i driver Linux esistenti (che sono GPLv2)
tramite un layer di compatibilità. Un core compatibile con la GPLv2 evita un
conflitto di licenza in quel momento.

L'immagine contiene anche lavoro di altri: le librerie di base di Rust (MIT o
Apache-2.0) e, su x86-64, le lettere di GNU Unifont (GPL-2.0-or-later) e GNU GRUB
(GPL-3.0-or-later), che avvia il kernel e non ne fa parte. `version` li elenca.

Ogni file sorgente riporta in testa un identificatore [SPDX](https://spdx.dev/),
così la licenza resta associata al singolo file anche se viene estratto dal
progetto.

Creato e mantenuto da **KekkoTech Softwares**.
Copyright © 2026 KekkoTech Softwares.
