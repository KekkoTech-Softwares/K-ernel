# K-ernel

A 64-bit x86-64 kernel written from scratch, in C and Rust.
Un kernel x86-64 a 64 bit scritto da zero, in C e Rust.

**[English](#english) · [Italiano](#italiano)**

---

## English

K-ernel is an operating-system kernel written from scratch. The goal is a
secure and fast kernel for PCs and servers, with Rust wherever a mistake would
be a memory bug. It is **pre-alpha** (version 0.3.0, "Leonardo"): not usable
for real work yet.

It uses no standard library: the code runs *freestanding*, with no operating
system beneath it. Booting goes through GRUB and the Multiboot standard; GRUB
hands over in 32-bit protected mode and the kernel switches to 64-bit long mode
itself.

The tree is split between architecture-independent code (`kernel/`) and
machine-specific code (`arch/<arch>/`), so that adding ARM or RISC-V later does
not mean rewriting everything. The former 32-bit (i686) port has been removed
and lives on in the git history.

### Status

The kernel runs in 64-bit mode in the upper half of the address space. All
physical memory up to 4 GiB is also mapped at `0xFFFF800000000000`, never
executable, and the identity map is gone: a null pointer is a page fault. It
installs its own GDT and IDT, turns an unhandled CPU exception into a register
dump and a halt (double fault, NMI and machine check run on their own stacks),
and keeps time on the 8254 at 100 Hz. It reads the memory map GRUB provides and
hands out physical memory one 4 KiB frame, or one contiguous run, at a time.
Every boot runs a self-test suite that asks the hardware what it actually
loaded.

For now only the first 4 GiB of RAM are used (the rest is ignored until full
paging arrives), and the kernel image itself is not yet write-protected: W^X
comes with the new page tables.

- [x] **Phase 0** — development environment (cross-compiled toolchain)
- [x] **Phase 1** — boot via GRUB/Multiboot, VGA and serial output
- [x] **Phase 2** — GDT and TSS (segmentation)
- [ ] **Phase 3** — IDT, exceptions and hardware interrupts (timer done, keyboard next)
- [ ] **Phase 4** — memory management (PMM done; next 4-level paging with W^X, then heap)
- [ ] **Phase 5** — multitasking
- [ ] **Phase 6** — drivers and filesystem

### Requirements

The kernel needs an **x86-64 CPU with no-execute support**; on anything else it
stops at boot with a message.

To build it, the only requirement on the host machine is **Docker**: the project
ships an image with the whole toolchain, namely Debian's GCC for x86-64
(`x86_64-linux-gnu-gcc`), `rustc` 1.101.0 (target `x86_64-unknown-none`), GNU
binutils, GNU Make, GDB, QEMU and GRUB with `xorriso` for building bootable
ISOs.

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
make            # builds the kernel to build/kernel.bin
make iso        # generates the bootable image build/k-ernel.iso
make run        # boots the kernel in QEMU
```

Edits made by the editor on the host are visible in the container immediately:
no need to rebuild the image or reopen the shell.

### Running the kernel

| Command        | What it does                                                   |
| -------------- | -------------------------------------------------------------- |
| `make run`     | Boots QEMU with no graphical window; serial output arrives straight in the terminal. |
| `make run-vga` | Shows the real VGA screen rendered in the terminal; serial goes to `build/serial.log`. |
| `make debug`   | Boots QEMU halted, waiting for GDB on port 1234.               |
| `make check`   | Verifies the binary carries a valid Multiboot header.          |
| `make clean`   | Removes all build artifacts.                                   |

To quit QEMU: `Ctrl-C`.

The `Ctrl-A` `X` sequence documented in many guides does **not** work here: it
is QEMU's multiplexer escape, active only when the monitor and the serial port
share one channel (as with `-nographic`). With `-serial stdio` the serial port
has the terminal to itself and `Ctrl-C` reaches QEMU as a plain SIGINT.

#### Debugging with GDB

Run `make debug` in one terminal, then open a second shell in the container
(`docker exec -it <container> bash`) and attach:

```sh
gdb build/kernel.bin -ex 'target remote :1234' -ex 'break kernel_main' -ex continue
```

### Project layout

```
arch/x86_64/boot.s    Multiboot header, checks on the CPU, boot page tables, jump to 64-bit
arch/x86_64/linker.ld Memory layout: loaded at 1 MiB, linked in the upper half
arch/x86_64/mod.rs    Root of the machine layer: what the rest of the kernel may ask of it
arch/x86_64/io.rs     Port I/O (inb/outb)
arch/x86_64/serial.rs COM1 serial port driver, used for logs
arch/x86_64/vga.rs    80x25 terminal on the VGA text buffer at physical 0xB8000
arch/x86_64/gdt.rs    GDT, TSS and the interrupt stacks
arch/x86_64/idt.rs    IDT, entry stubs, dispatcher and register dump
arch/x86_64/pic.rs    8259A pair: remapped off the exception vectors, masks, EOI
arch/x86_64/pit.rs    8254 timer: 100 Hz on IRQ 0, 64-bit tick counter
arch/x86_64/tests.rs  Self tests that read the machine state back from the CPU
kernel/kernel.c       kernel_main: the generic entry point
kernel/kprintf.c      Formatted output, log levels, output channels
kernel/string.c       Freestanding string/memory helpers
kernel/panic.c        kpanic: the last words of a kernel that cannot go on
kernel/ktest.c        Boot-time self-test suite
kernel/lib.rs         Root of the Rust crate: panic handler, bridge to the C side
kernel/multiboot.rs   Memory map parser: untrusted input, every length checked
kernel/mm/pmm.rs      Physical memory manager: a bitmap, one bit per 4 KiB frame
kernel/mm/pmm_test.rs Self tests for the allocator and for malformed maps
include/              Generic public headers (arch.h, kprintf.h, pmm.h, types.h, ...)
grub.cfg              GRUB menu entry to boot the kernel
Makefile              Build, ISO generation and QEMU launch
docker/               Toolchain image
```

`kernel/` is machine-independent; `arch/x86_64/` is everything specific to the
machine. The submodules of the machine layer are private Rust modules, so the
rest of the crate cannot reach a port or a descriptor by mistake, and C code
sees only `include/`. This is the seam that keeps future ports (ARM, RISC-V)
tractable.

### Why these choices

**C and Rust side by side.** The generic core (`kernel_main`, formatted output,
strings, panic, the test runner) is C. All new code is Rust, the machine layer
included: `unsafe` stays at the edges, where it touches registers, raw pointers
and C, and overflow checks stay on in optimised builds. It is `no_std`, has no
external crates, and links into the same binary.

**GRUB instead of a custom bootloader.** Writing a bootloader is a project of
its own, full of legacy detail (real mode, BIOS, the A20 gate) that would eat
weeks before touching the kernel. GRUB loads the kernel, switches to protected
mode and hands over the memory map. A custom bootloader stays a possible
separate project.

**Loaded at 1 MiB, run in the upper half.** Below that mark memory is taken by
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

Every source file carries an [SPDX](https://spdx.dev/) identifier at the top,
so the license stays attached to each file even when extracted from the
project.

Created and maintained by **KekkoTech Softwares**.
Copyright © 2026 KekkoTech Softwares (Matteo Checcacci).

---

## Italiano

K-ernel è un kernel di sistema operativo scritto da zero. L'obiettivo è un
kernel per PC e server, sicuro e veloce, con Rust ovunque un errore sarebbe un
bug di memoria. È in **pre-alpha** (versione 0.3.0, "Leonardo"): non è ancora
utilizzabile per lavoro vero.

Non usa alcuna libreria standard: il codice gira *freestanding*, senza nessun
sistema operativo sotto. Il boot avviene tramite GRUB e lo standard Multiboot:
GRUB consegna la macchina in protected mode a 32 bit e il kernel passa da sé in
long mode a 64 bit.

Il codice è diviso fin da subito tra la parte indipendente dall'architettura
(`kernel/`) e quella specifica della macchina (`arch/<arch>/`), così che
aggiungere in futuro ARM o RISC-V non significhi riscrivere tutto. Il
precedente port a 32 bit (i686) è stato rimosso e resta nella storia di git.

### Stato

Il kernel gira in modalità a 64 bit nella metà alta dello spazio di indirizzi.
La memoria fisica fino a 4 GiB è mappata anche a `0xFFFF800000000000`, mai
eseguibile, e la mappa identità non c'è più: un puntatore nullo è un page
fault. Installa la propria GDT e la propria IDT, trasforma un'eccezione non
gestita in un dump dei registri e un arresto (double fault, NMI e machine check
hanno uno stack proprio), e tiene il tempo sull'8254 a 100 Hz. Legge la memory
map fornita da GRUB e assegna la memoria fisica a frame da 4 KiB, singoli o
contigui. A ogni avvio gira una suite di self test che chiede all'hardware cosa
ha caricato davvero.

Per ora vengono usati solo i primi 4 GiB di RAM (il resto è ignorato finché non
arriva il paging completo), e l'immagine del kernel non è ancora protetta in
scrittura: il W^X arriva con le nuove page table.

- [x] **Fase 0** — ambiente di sviluppo (toolchain cross-compilata)
- [x] **Fase 1** — boot via GRUB/Multiboot, output VGA e seriale
- [x] **Fase 2** — GDT e TSS (segmentazione)
- [ ] **Fase 3** — IDT, eccezioni e interrupt hardware (timer fatto, poi la tastiera)
- [ ] **Fase 4** — gestione della memoria (PMM fatto; poi il paging a 4 livelli con W^X, quindi l'heap)
- [ ] **Fase 5** — multitasking
- [ ] **Fase 6** — driver e filesystem

### Requisiti

Il kernel richiede una **CPU x86-64 con supporto no-execute**; su qualunque
altra il boot si ferma con un messaggio.

Per compilarlo, l'unico requisito sulla macchina host è **Docker**: il progetto
include un'immagine con tutta la toolchain, cioè il GCC di Debian per x86-64
(`x86_64-linux-gnu-gcc`), `rustc` 1.101.0 (target `x86_64-unknown-none`), GNU
binutils, GNU Make, GDB, QEMU e GRUB con `xorriso` per generare le ISO
avviabili.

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
make            # compila il kernel in build/kernel.bin
make iso        # genera l'immagine avviabile build/k-ernel.iso
make run        # avvia il kernel in QEMU
```

Le modifiche ai file fatte dall'editor sulla macchina host sono visibili subito
nel container: non serve ricostruire l'immagine né riaprire la shell.

### Eseguire il kernel

| Comando        | Cosa fa                                                        |
| -------------- | -------------------------------------------------------------- |
| `make run`     | Avvia QEMU senza finestra grafica; l'output della porta seriale arriva direttamente nel terminale. |
| `make run-vga` | Mostra il vero schermo VGA renderizzato nel terminale; la seriale finisce in `build/serial.log`. |
| `make debug`   | Avvia QEMU in pausa, in attesa di GDB sulla porta 1234.        |
| `make check`   | Verifica che il binario contenga un header Multiboot valido.   |
| `make clean`   | Rimuove tutti gli artefatti di build.                          |

Per uscire da QEMU: `Ctrl-C`.

La sequenza `Ctrl-A` `X` documentata in molte guide qui **non** funziona: è
l'escape del multiplexer di QEMU, attivo solo quando il monitor e la porta
seriale condividono lo stesso canale (come con `-nographic`). Con
`-serial stdio` la seriale ha il terminale per sé e `Ctrl-C` arriva a QEMU come
un normale SIGINT.

#### Debug con GDB

Avvia `make debug` in un terminale, poi apri una seconda shell nel container
(`docker exec -it <container> bash`) e collegati:

```sh
gdb build/kernel.bin -ex 'target remote :1234' -ex 'break kernel_main' -ex continue
```

### Struttura del progetto

```
arch/x86_64/boot.s    Header Multiboot, controlli sulla CPU, page table di boot, salto a 64 bit
arch/x86_64/linker.ld Layout di memoria: caricato a 1 MiB, linkato nella metà alta
arch/x86_64/mod.rs    Radice del livello macchina: cosa il resto del kernel può chiedergli
arch/x86_64/io.rs     Port I/O (inb/outb)
arch/x86_64/serial.rs Driver della porta seriale COM1, usata per i log
arch/x86_64/vga.rs    Terminale 80x25 sul VGA text buffer, all'indirizzo fisico 0xB8000
arch/x86_64/gdt.rs    GDT, TSS e gli stack di interrupt
arch/x86_64/idt.rs    IDT, stub di ingresso, dispatcher e dump dei registri
arch/x86_64/pic.rs    Coppia 8259A: rimappata fuori dai vettori delle eccezioni, maschere, EOI
arch/x86_64/pit.rs    Timer 8254: 100 Hz su IRQ 0, contatore di tick a 64 bit
arch/x86_64/tests.rs  Self test che rileggono dalla CPU lo stato della macchina
kernel/kernel.c       kernel_main: il punto d'ingresso generico
kernel/kprintf.c      Output formattato, livelli di log, canali di output
kernel/string.c       Helper freestanding per stringhe/memoria
kernel/panic.c        kpanic: le ultime parole di un kernel che non può continuare
kernel/ktest.c        Suite di self test al boot
kernel/lib.rs         Radice del crate Rust: panic handler, ponte verso il C
kernel/multiboot.rs   Parser della memory map: input non fidato, ogni lunghezza verificata
kernel/mm/pmm.rs      Gestore della memoria fisica: una bitmap, un bit per frame da 4 KiB
kernel/mm/pmm_test.rs Self test dell'allocatore e delle mappe malformate
include/              Header pubblici generici (arch.h, kprintf.h, pmm.h, types.h, ...)
grub.cfg              Voce di menu di GRUB per avviare il kernel
Makefile              Build, generazione della ISO e avvio di QEMU
docker/               Immagine con la toolchain
```

`kernel/` è indipendente dalla macchina; `arch/x86_64/` è tutto ciò che è
specifico della macchina. I sottomoduli del livello macchina sono moduli Rust
privati, quindi il resto del crate non può raggiungere una porta o un
descrittore per sbaglio, e il codice C vede solo `include/`. È questa la
cucitura che tiene gestibili i port futuri (ARM, RISC-V).

### Perché queste scelte

**C e Rust fianco a fianco.** Il nucleo generico (`kernel_main`, output
formattato, stringhe, panic, esecuzione dei test) è in C. Tutto il codice nuovo
è in Rust, livello macchina compreso: `unsafe` resta ai bordi, dove tocca
registri, puntatori grezzi e C, e i controlli di overflow restano attivi anche
nelle build ottimizzate. È `no_std`, non ha crate esterni e finisce nello
stesso binario.

**GRUB invece di un bootloader custom.** Scrivere un bootloader è un progetto a
sé, pieno di dettagli legacy (real mode, BIOS, gate A20) che ruberebbero
settimane prima ancora di toccare il kernel. GRUB carica il kernel, lo mette in
protected mode e gli passa la memory map. Un bootloader custom resta un
possibile progetto separato.

**Caricato a 1 MiB, eseguito nella metà alta.** Sotto quella soglia la memoria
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

Ogni file sorgente riporta in testa un identificatore [SPDX](https://spdx.dev/),
così la licenza resta associata al singolo file anche se viene estratto dal
progetto.

Creato e mantenuto da **KekkoTech Softwares**.
Copyright © 2026 KekkoTech Softwares (Matteo Checcacci).
