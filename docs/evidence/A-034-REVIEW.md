# A-034 — Revisión de integración

Los siete hashes del Submit coincidieron. La interfaz se integró en bd7eb39bad00902484368603f6a3ca3b6dc8a6ae y el puerto real de escritorio en c8ee6bb11bd4e1ee21b28a0bb02aa08d4e7aa391.

Codex verificó inicio, apertura, recarga y parada desde el ejecutable. El conflicto de puerto se comprobó por el adaptador de escritorio con puerto explícito. Antigravity reportó 131 pruebas, incluida la cobertura GPUI del cambio de workspace con backend de prueba. Codex verificó también el cambio desde el ejecutable: abrió site-second mediante el selector con Live Server activo en site-live. El nuevo workspace mostró Go Live y la conexión al puerto anterior devolvió ConnectionRefused. Véase [la evidencia del adaptador](C-034-S03.md).
