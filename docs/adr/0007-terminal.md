# ADR 0007 — Aislar TerminalService de GPUI y del emulador

Propuesta para revisión del consumidor A-030. Publicar TerminalService en nexo-contracts. App inyectará un puerto opcional. El transporte entre UI y trabajador usa comandos rápidos, un receptor acotado, revisiones y estados consultables. Las solicitudes de snapshot tienen correlación propia y la UI vuelve a consultar ante saturación. El trabajador conserva los límites de memoria y la gestión de procesos. El contrato distingue el texto pegado de teclas porque la codificación depende del modo del emulador.

El candidato de C-030 es alacritty_terminal para cuadrícula y VT, con su backend PTY como primera opción. portable-pty es alternativa de transporte si hace falta mayor control de ciclo de vida. Se evita mantener en Nexo una implementación propia de VT basada solo en vte. C-030 medirá el costo y validará ConPTY, PTY Unix, shells, Unicode, cierre y cotas antes de fijar dependencias. [Diseño y fuentes](../tasks/TERMINAL_SERVICE.md)

A-030 desarrolla y prueba con un doble. C-033 ensambla y valida el recorrido real y la ausencia de PTY al arrancar.
