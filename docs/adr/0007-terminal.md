# ADR 0007 — Aislar TerminalService de GPUI y del emulador

Propuesta para revisión del consumidor A-030. Publicar TerminalService en nexo-contracts. App inyectará un puerto opcional. El transporte entre UI y trabajador usa comandos rápidos, un receptor acotado, revisiones y estados consultables. Las solicitudes de snapshot tienen correlación propia y la UI vuelve a consultar ante saturación. El trabajador conserva los límites de memoria y la gestión de procesos. El contrato distingue el texto pegado de teclas porque la codificación depende del modo del emulador.

El candidato de C-030 es alacritty_terminal para cuadrícula y VT, con su backend PTY como primera opción. portable-pty es alternativa de transporte si hace falta mayor control de ciclo de vida. Se evita mantener en Nexo una implementación propia de VT basada solo en vte. C-030 medirá el costo y validará ConPTY, PTY Unix, shells, Unicode, cierre y cotas antes de fijar dependencias. [Diseño y fuentes](../tasks/TERMINAL_SERVICE.md)

A-030 desarrolla y prueba con un doble. C-033 ensambla y valida el recorrido real y la ausencia de PTY al arrancar.

## Implementación Windows de Developer Preview

Nexo usa alacritty_terminal 0.26.0 para la cuadrícula y el procesamiento VT. El transporte de Windows usa ConPTY, con E/S en trabajadores y un Job Object asociado al crear el proceso. La asociación atómica permite cerrar descendientes sin una ventana entre el arranque del shell y su incorporación al job. El constructor del servicio se limita a preparar el estado y los canales. La apertura explícita inicia el shell y sus trabajadores.

El receptor del contrato usa eventos acotados, revisiones y snapshots correlacionados. La cancelación tiene una señal independiente de la cola de comandos. Se acotan dimensiones, historial, cargas de entrada y ritmo de parseo. El backend de Windows queda separado del contrato Rust. El transporte Unix y la composición en producción corresponden a las validaciones de integración posteriores.
