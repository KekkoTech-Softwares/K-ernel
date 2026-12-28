/* SPDX-License-Identifier: GPL-2.0-only
 * Copyright (c) 2026 KekkoTech Softwares (Matteo Checcacci)
 *
 * serial.h — COM1 serial port output, the kernel logging channel.
 */

#ifndef SERIAL_H
#define SERIAL_H

#include <stddef.h>

void serial_init(void);
void serial_putchar(char c);

#endif /* SERIAL_H */
