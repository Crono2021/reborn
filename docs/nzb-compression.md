# Compresión de los NZB guardados en el coordinador

El coordinador guarda en `nzb/` una copia de cada NZB que recibe de los
workers o que se importa. Desde la decisión **D33** se guardan comprimidos con
**zstd nivel 3** (`{id}.nzb.zst`). Solo cambia esa copia local: la descarga
desde el panel, la copia en Telegram y los workers siguen viendo XML normal.
Los `{id}.nzb` guardados por versiones anteriores se siguen leyendo y
borrando sin migración.

## Por qué no se puede comprimir más

Cada segmento lleva un Message-ID con **128 bits aleatorios** (`ids.rs`). Lo
aleatorio no se comprime, así que con segmentos de 700 KiB (~1.460 por GB)
hay un suelo de **~22 KB por GB publicado**. El resto del XML (etiquetas,
números, dominio repetido) se comprime casi entero. Ningún compresor puede
bajar del suelo: zstd -3 se queda a un 36 % de él y zstd -19 a un 18 %.

## Medición

NZB con el formato exacto que genera reborn: 6.287 segmentos, 4,5 GB
publicados, 571.441 bytes de XML. Servidor de 4 vCPU (Ubuntu 24.04), media de
20 ejecuciones de las herramientas de línea de órdenes (los milisegundos
incluyen arrancar el proceso: sirven para comparar, no como valor absoluto).
Un NZB real de ngPost del mismo archivo dio cifras casi idénticas (zstd -3:
137.670 bytes; brotli -11: 112.871 bytes).

| Compresor | Tamaño | Ratio | Comprimir | Descomprimir |
|---|---|---|---|---|
| Sin comprimir | 571 KB | 1,0× | — | — |
| lz4 -1 | 244 KB | 2,3× | 9 ms | 10 ms |
| lz4 -9 | 224 KB | 2,5× | 29 ms | 7 ms |
| gzip -1 | 170 KB | 3,4× | 27 ms | 16 ms |
| gzip -6 | 159 KB | 3,6× | 34 ms | 13 ms |
| gzip -9 | 158 KB | 3,6× | 54 ms | 13 ms |
| xz -1 | 160 KB | 3,6× | 193 ms | 43 ms |
| **zstd -3** | **137 KB** | **4,2×** | **23 ms** | **12 ms** |
| zstd -1 | 133 KB | 4,3× | 21 ms | 16 ms |
| zstd -9 | 133 KB | 4,3× | 62 ms | 16 ms |
| brotli -5 | 132 KB | 4,3× | 56 ms | 12 ms |
| brotli -9 | 132 KB | 4,3× | 192 ms | 12 ms |
| bzip2 -9 | 128 KB | 4,5× | 178 ms | 127 ms |
| xz -6 | 127 KB | 4,5× | 763 ms | 43 ms |
| xz -9e | 121 KB | 4,7× | 1.063 ms | 38 ms |
| zstd -19 | 119 KB | 4,8× | 1.238 ms | 14 ms |
| zstd -22 --ultra | 119 KB | 4,8× | 2.515 ms | 15 ms |
| brotli -11 | 115 KB | 5,0× | 2.538 ms | 14 ms |
| *Suelo teórico* | *101 KB* | *5,7×* | — | — |

NZB más grandes (`/usr/bin/time`, mismo servidor, una ejecución):

| NZB | XML | zstd -3 | zstd -19 |
|---|---|---|---|
| Película de 10 GB (13.951 segmentos) | 1,27 MB | 305 KB · 0,05 s · 6 MB RAM | 270 KB · 2,3 s · 38 MB RAM |
| Subida de 215 GB (300.000 segmentos) | 27,8 MB | 6,4 MB · **0,6 s** · 33 MB RAM | 6,6 MB · **79 s** · 120 MB RAM |

Descomprimir: 0,01 s (película) y 0,1–0,4 s (215 GB) con cualquiera de los
dos niveles.

## Por qué zstd -3 y no un nivel alto

- Se queda con casi todo el ahorro posible: 4,2× frente a 4,8× de zstd -19
  y 5,7× del suelo teórico.
- El tiempo de los niveles altos crece con el tamaño del NZB: zstd -19 tardó
  **79 s** con el NZB de una subida de 215 GB (y unos 3 min cerca del límite
  de 64 MB, estimado), en un coordinador que puede tener una sola vCPU y con
  un worker que espera la respuesta 120 s. zstd -3: 0,6 s.
- Con el NZB grande, zstd -3 incluso comprimió algo más que -19 (6,4 MB
  frente a 6,6 MB): los niveles altos no ganan siempre.
- Descartados: lz4 y gzip comprimen bastante menos con un coste parecido;
  bzip2 y xz son mucho más lentos; zstd -19, -22 y brotli -11 multiplican por
  50–100 el tiempo de CPU para ganar un 13–16 %.

La compresión se hace fuera del bloqueo de la base de datos, en un hilo de
bloqueo de Tokio, y una entrega repetida de un worker (reintento tras un
tiempo de espera) se responde antes de volver a comprimir.

## Ejemplo: 100.000 películas de 10 GB

| | Por película | 100.000 películas (1 PB publicado) |
|---|---|---|
| XML sin comprimir (antes) | 1,27 MB | **127 GB** |
| gzip -6 | 354 KB | 35 GB |
| **zstd -3 (ahora)** | **305 KB** | **30,5 GB** |
| zstd -19 | 270 KB | 27 GB |
| Suelo teórico | 223 KB | 22 GB |

Se ahorran **~96 GB (−76 %)** de disco en el coordinador. El coste: unos
0,05 s de CPU por película al recibir su NZB, una sola vez. zstd -19 solo
ahorraría 3,5 GB más, a cambio de ~2,3 s por película.

## Cómo reproducirlo

```bash
# NZB con el formato de reborn: N segmentos con ids base32 de 128 bits
python3 gen.py 6287 reborn_4.5GB.nzb
for l in 3 19; do zstd -q -$l -c reborn_4.5GB.nzb | wc -c; done
brotli -q 11 -c reborn_4.5GB.nzb | wc -c
xz -6 -c reborn_4.5GB.nzb | wc -c
```

`gen.py` escribe un `<file>` con `N` segmentos
`<segment bytes="…" number="i">{26 caracteres base32}@{dominio}</segment>`,
igual que `reborn_nzb::Nzb::to_xml` con `new_message_id`.
