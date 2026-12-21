# Auditoría de operabilidad de la UI de Forge

Fecha: 2026-12-10. Versión inspeccionada: `fe17a8abdb0845e164de66f8e1a5b7f0d84d9571`, Forge 0.9.3 con V198, instalada en `http://127.0.0.1:42243`. El código inspeccionado está en `target/correction-integration-barriers`; el checkout principal sigue en 0.9.2 y no es la versión de la instancia.

**Resultado: NO-GO para considerar resuelto el uso diario de FP-003 exclusivamente desde la UI.** Los recorridos básicos existen, pero algunas recuperaciones, políticas y operaciones de evidencia requieren API/MCP o asistencia técnica. La pantalla tampoco separa siempre los hechos actuales de solicitudes repetidas y fallos históricos.

La auditoría contrasta contratos, componentes, rutas y lecturas autenticadas de la instancia. Las capturas aportadas por el propietario sirven de evidencia visual de la Task. No hubo navegador conectado: recorrido interactivo, teclado, móvil, contraste y zoom quedan **NOT RUN** en esta auditoría. Los hallazgos de código no se presentan como una aceptación visual global.

No se han aplicado correcciones de producto, cambiado defaults, respondido decisiones, asignado WorkUnits, ampliado presupuestos ni relanzado Agents. Las comprobaciones de componentes se ejecutan en una copia desechable; su resultado se detalla al final.

## Criterios de uso

El contrato de [modelo operativo](../concepts/task-operating-model.md) permite que el Humano defina objetivo, restricciones, autonomía y decisiones. El flujo normal debe permitirle conocer quién actúa, qué está bloqueado, qué debe decidir y qué ocurrirá después. La operación habitual no debe exigir UUID, JSON de política, SQL, REST ni conocimiento de las tablas internas.

Un bloqueo debe mostrar su causa actual, consumo y límite cuando corresponda, responsable y acción concreta. Una comunicación no se debe confundir con una autorización o un arranque. Los cambios de alcance y autoridad conservan sus decisiones humanas exactas. Revisión, validación, integración y aceptación siguen siendo hechos diferentes.

## Cobertura funcional

Se inventariaron los 21 patrones de ruta de `web/src/router.tsx`. «Disponible» significa que se encontró un control y su operación; no certifica que todos sus estados se hayan probado en un navegador.

| Área | Superficie encontrada | Resultado de operabilidad |
| --- | --- | --- |
| Acceso y cuenta | Login, registro, OAuth, perfil y PAT | Controles presentes; recorrido real y permisos restringidos NOT RUN. |
| Navegación | Sidebar, Board, Tasks y buscador | Presente; búsqueda limitada a páginas cargadas, A12. |
| Proyecto y equipo | Repos, miembros, roles, rutas de calidad y defaults de equipo | Presente; faltan defaults de autonomía y edición de política de revisión, A02/A06. |
| Agents y runtimes | Agents, proveedores, perfiles y daemons | Presente; identidad incompleta puede parecer indisponibilidad, A09. |
| Alta de Task | Objetivo, repositorios y vista del equipo heredado | Presente; selección inicial de repositorio y descubrimiento de contexto siguen siendo limitaciones conocidas. |
| Plan de proyecto | Grafo, propuestas, aplicación y autorización de lotes | Presente; propuesta asistida por Copilot es un flujo válido, no una función ausente por carecer de editor JSON. |
| Plan de Task | Preparación, aprobación y ejecución del plan exacto | Presente; acciones de continuidad y recuperación no cubren todos los bloqueos, A01/A16/A17. |
| Overview | Situación, siguiente paso, decisiones y actividad | Parcial; repetición de hallazgos y varias superficies de diagnóstico, A03/A16. |
| WorkUnits | Crear, asignar, dependencias, preparar e integrar | Presente en modo avanzado; trabajo automático incompleto necesita reconciliación, A04/A15. |
| Revisión humana | Sujeto exacto, informe y envío | Controles presentes; no sustituyen decisiones de presupuesto ni evidencias externas. |
| Cobertura de revisión | Política efectiva, rangos, checkpoints y findings | Lectura presente; edición de política y retry de checkpoint ausentes, A06/A07. |
| Validación y Gates | Catálogo versionado, resultados, comparaciones y evaluación | Presente. Encolar comandos arbitrarios desde la UI no forma parte del contrato. Algunos errores se presentan también como listas vacías, A10. |
| Evidencia y Artifacts | Lectura paginada de Artifacts y paquetes de WorkUnit | Parcial; falta incorporar/referenciar evidencia de forma guiada y entregarla al revisor, A05. |
| Ejecuciones y recuperación | Logs, uso, cancelación, follow-up y retry de disponibilidad | Presente; la excepción exacta por agotamiento de fallos no tiene recorrido UI, A17. |
| Integración, PR y entrega | Integración por WorkUnit, estado por repo, feedback y aprobaciones externas | Parcial; falta una presentación revisable de la acción externa, A08. |
| Copilot | Asignación, conversación y actividad del proyecto | Presente y separado de la autoridad del orquestador. No debe convertirse en una vía alternativa para resolver fallos de plataforma. |
| Operations | Presión, incidencias, actividad y enlaces | Presente; el enlace genérico a Execution no corresponde a una ruta registrada, A11. |

## Evidencia del caso FP-003

Snapshot de lectura: **2026-12-10 11:55 Europe/Madrid**. Task `7134f2d8-2bd4-4e1a-b342-95e0ea3461d2`.

- Lifecycle `active`, con **0 Executions activas**. `active` no implica que haya un Agent ejecutando.
- Coordinación **301/448**; corrección/recheck **16/16**. Quality requests y rutas tienen otros límites independientes: 64 y 16.
- Última solicitud `9f628022-edda-4907-9bb4-3c0701e15794`: `review_findings`, `failed`, código `coordination.plan_invalid`, mensaje `range correction and recheck round budget is exhausted`.
- Dos solicitudes humanas abiertas, `357da3b7…` y `12258f20…`, repiten exactamente los tres finding IDs de SSM, Cognito y DynamoDB, con fuentes ReviewReport distintas. La API de findings abiertos devuelve tres P1 únicos.
- WorkUnit `bb4f8beb-56bf-49bb-881d-8280da424b51`: abierta desde el 8 de diciembre, sin Actor asignado, sin selección explícita de repositorios y sin dependencias. El texto acota `firepos-infra`, pero ese texto no constituye un alcance técnico persistido.
- La recuperación sí se integró en `214bdf7a`. La revisión nueva terminó a las 10:23; el efecto posterior del coordinador falló a las 10:25 por el límite de rondas. No es el bloqueo de cuota de la madrugada.
- `task_rework_automation_intent` no contiene filas para esta Task. El mecanismo que reactiva esas filas al ampliar rondas no puede, por sí mismo, recuperar esta solicitud fallida.
- El catálogo autenticado devuelve 16 Agents, incluye al coordinador y resuelve su nombre y harness. La indisponibilidad no puede inferirse de que un componente no haya recibido todavía su identidad.

El historial contiene 2.139 Executions fallidas de orquestación y 297 de revisión, además de 151 y 18 completadas respectivamente. Son registros técnicos históricos, no 2.436 llamadas facturadas ni rondas consumidas. Su volumen hace necesario separar reintentos técnicos de progreso y consumo cognitivo.

## Hallazgos prioritarios

P1 significa que el recorrido necesario para controlar o recuperar trabajo desde la UI queda incompleto. P2 identifica fricción, información engañosa o navegación defectuosa. No se ha confirmado un P0.

| ID | Prioridad | Hallazgo y evidencia | Criterio de cierre |
| --- | --- | --- | --- |
| A01 | P1 | Agotar rondas de revisión aparece como plan inválido y deriva a *Advanced work*. El actualizador de límites reactiva intents de rework y quality requests, no la solicitud `review_findings` fallida de FP-003. [S01], [S02], [S03]. | Mostrar el presupuesto exacto y una recuperación explícita de esa solicitud. Tras una ampliación humana, reutilizar un output guardado solo si sus bindings y autoridad siguen válidos; aplicar efectos una vez, sin reset de consumo ni repetición innecesaria del modelo. |
| A02 | P1 | Defaults fijos de 32 turnos y 16 rondas, sin configuración por proyecto. El acceso rápido añade ocho turnos; el editor muestra máximos, pero no el consumo de corrección/ruta junto a cada campo. [S04], [S05], GET de límites/defaults. | Defaults suficientes, heredables y visibles antes de ejecutar; consumo/límite/alcance de cada contador; avisos previos y una ampliación con cantidad clara. No reautorizar Tasks existentes silenciosamente. |
| A03 | P1 | Dos preguntas abiertas muestran los mismos tres P1 varias veces. El contador de solicitudes y las listas de findings usan unidades distintas sin explicarlo. [S06], [S07], API y capturas. | Distinguir solicitudes y hallazgos únicos; agrupar referencias repetidas, mostrar la fuente aplicable e historial. Una respuesta se aplica solo a su binding exacto; no propagar autoridad entre informes por semejanza textual. |
| A04 | P1 | La WorkUnit automática `bb4f8beb…` quedó sin asignación ni repositorio explícito. El bloqueo de admisión es correcto, pero traslada al usuario la reparación de una coordinación incompleta. | Reconciliar trabajo existente con Actor elegible, repo, procedencia y revisión exactos mediante operaciones normales. Evitar duplicarlo o ampliar el alcance a todos los repositorios de la Task. La UI debe ofrecer el recorrido concreto de recuperación. |
| A05 | P1 | No hay un gestor UI de Project media ni creación guiada de Task Artifacts. Los inputs avanzados requieren IDs escritos a mano. El scheduler de checkpoint crea el revisor con `artifact_input_ids: Vec::new()`. El backend no recibió las capturas que ya estaban disponibles y aceptadas en infra. [S08], [S09], [S10]. | Poder incorporar o seleccionar evidencia existente, inspeccionar su origen/revisión/digest y vincularla al trabajo y revisión exactos. El revisor debe recibir los inputs autorizados sin acceso implícito a repositorios o directorios ajenos. Incorporar evidencia no equivale a aceptarla. |
| A06 | P1 | REST permite editar la política de revisión de Task y el default del Project; la UI solo consulta y presenta las políticas. [S11], [S12]. | Editor para owner/admin con riesgo, reviewer, umbrales, cobertura y revisión esperada; explicar efecto sobre tareas nuevas y existentes. Conservar independencia y controles de concurrencia. |
| A07 | P1 | Existe `POST /tasks/{id}/review-checkpoints/{checkpoint_id}/retry`, pero la UI de cobertura solo enumera el estado y `blocked_code`. [S11], [S12]. | Reintento del checkpoint exacto con versión vigente, causa comprensible y consecuencias visibles; si otro bloqueo impide el retry, indicarlo antes de prometer continuación. |
| A08 | P1 | Las acciones externas de PR pueden aprobarse viendo tipo, estado, digest y referencias, sin resolver el repo ni presentar el contenido del `summary_artifact_id`, que sí existe en el DTO. [S13]. | Antes de aprobar: repositorio/destino, acción concreta, commit esperado y contenido exacto o diff que se publicará. Preview vinculado al digest; aprobación humana conserva todas sus comprobaciones. |
| A09 | P2 | `ActorIdentity` convierte ausencia de datos en `Harness unavailable` y `Host not pinned`. TaskDetail carga una página de Agents sin completar la paginación ni resolver cada Actor por ID. [S14], [S15]. | Distinguir carga, error, identidad no encontrada y disponibilidad real. Resolver los Actors referenciados aunque queden fuera de la primera página. `daemon_id: null` no se debe presentar como fallo cuando el host embebido es válido. |
| A10 | P2 | Algunos paneles convierten `data ?? []` en ausencia de ValidationRuns o review lines sin proteger ese mensaje ante error. Otros paneles ya tratan esos estados correctamente. [S15]. | Carga, error, vacío confirmado y datos anteriores deben ser estados diferentes, con retry donde proceda. No mostrar «no hay evidencia» por un fallo de consulta. |
| A11 | P2 | Operations construye `/executions/{id}` para ciertos errores; el router registra `/tasks/{taskId}/executions/{executionId}`. El snapshot de Operations no tenía un error de ese tipo, por lo que este caso se confirma por código, no por clic real. [S16], [S17]. | Resolver Task y Execution exactas para el enlace o no ofrecer un enlace inválido; prueba de navegación con un error de Execution. |
| A12 | P2 | El buscador filtra las Tasks ya cargadas por `useTasksQuery(projectId, {})`; no busca en servidor ni solicita páginas siguientes. Puede mostrar *No results* aunque exista una Task posterior. [S18]. | Búsqueda sobre el conjunto autorizado completo, con carga/error visibles y resultados de Tasks fuera de la primera página. |
| A13 | P2 | Paneles de repositorios, cobertura, validación e integración usan UUID como identificación principal aunque los repositorios tienen nombre. [S12], [S19]. | Nombre legible y rol como identificación principal, con UUID/commit/digest copiables en detalles. |
| A14 | P2 | La coordinación de revisiones se etiqueta *preparation turns*. Los paneles nuevos tienen inglés fijo mientras parte de la aplicación usa i18n español/inglés. [S03], [S05], [S06]. | Vocabulario consistente de coordinación, corrección, revisión y cuota; traducciones de los recorridos principales según el idioma seleccionado. |
| A15 | P2 | Elegir un Execution en el selector de integración ejecuta `onIntegrate` inmediatamente. La selección mezcla inspección y mutación. [S09]. | Seleccionar primero y ejecutar mediante una acción explícita que indique repo y resultado. Navegar con teclado por las opciones no debe iniciar una integración. |
| A16 | P2 | La intervención y el editor de límites quedan bajo varios desplegables. Para el fallo actual, el siguiente paso conduce a *Advanced work*, que cambia de sección sin resolver el presupuesto ni la solicitud. Los diagnósticos repiten bloqueos y conflictos anteriores. [S03], [S15], capturas. | Una situación principal y una acción concreta aplicable. Acceso directo al formulario relevante y a su resultado; historia separada. Un conflicto recuperado se considera sustituido solo con una relación durable que lo pruebe. |
| A17 | P1 | La excepción exacta por agotamiento de reintentos se registra mediante Proposal/Decision y la procesa `TaskFailureRetryService`; no se encontró un formulario UI que complete ese circuito. Las decisiones estructuradas de `ask_human` son otro recurso. [S20], inventario de hooks/componentes. | Flujo humano para inspeccionar y aprobar/rechazar una excepción ligada al agotamiento concreto, conservando el historial. No introducir un reset global ni autoridad inferida de una nota de texto. |

A04 y parte de A05/A16 requieren reparar el flujo de dominio además de la presentación. No se cierran cambiando solo mensajes o escondiendo registros.

### Limitaciones de producto ya conocidas

La creación desde objetivo y el descubrimiento de contexto siguen dependiendo de la selección inicial de repositorios y del contexto realmente disponible para el coordinador. La posibilidad de proponer un conjunto de repositorios no resuelve por sí sola la elección inicial de `Task.repo_id`. Este punto ya está recogido en [FirePOS onboarding friction](../plans/firepos-onboarding-friction.md); debe mantenerse en el plan de producto y no confundirse con un selector que simplemente se pueda ocultar.

Los formularios manuales de roles, WorkUnits y políticas pueden conservar opciones técnicas en modo avanzado. Eso no debe convertirlos en el recorrido obligatorio para resolver un bloqueo rutinario generado por el propio flujo guiado.

## Defaults de autonomía propuestos

Los límites actuales de tareas nuevas se fijan en V163. Esa migración histórica no se debe editar. Una implementación posterior requiere un cambio hacia delante que preserve límites expresamente autorizados, consumo y tareas instaladas.

| Parámetro | Default actual de nuevas Tasks | Propuesta inicial |
| --- | --- | --- |
| Turnos del coordinador | 32 | **256** |
| Rondas de corrección y recheck por Task | 16 | **64** |
| Quality requests por Task | 64 | Mostrarlo separadamente; no cambiarlo como efecto colateral. |
| Quality requests por cadena | 16 | Mostrarlo separadamente; no cambiarlo como efecto colateral. |

256/64 es una propuesta de producto, no una capacidad demostrada suficiente para todo paquete. Da ocho veces más margen de coordinación y cuatro veces más margen de corrección que los defaults actuales. FP-003 es multirrepositorio y comparte el contador de corrección entre sus repositorios; 16 no equivale a 16 por repositorio.

La propuesta incluye configuración owner/admin a nivel de Project y override explícito por Task. La creación debe mostrar los valores heredados antes de autorizar trabajo. Cambiar defaults afecta a tareas nuevas; las existentes necesitan su actualización humana versionada. Los límites de alcance, acciones externas, revisión y merge son independientes.

La UI debe mostrar consumo real de todos los contadores, qué operaciones cobran cada uno y qué incluye cada ampliación. Propuesta de avisos al 80 % y 95 %, sin ampliar automáticamente. El acceso rápido debe permitir una cantidad razonable o editable en lugar de exigir sucesivas ampliaciones de ocho. No se ofrece ejecución ilimitada.

El caso FP-003 pasó de 32 a 40, 48, 256 y 448 turnos, manteniendo las rondas en 16. Esto explica por qué las ampliaciones de coordinación no evitaron el bloqueo actual. Las miles de admisiones técnicas fallidas tampoco justifican dimensionar presupuestos como si cada registro fuera una ronda útil: hay que mejorar recuperación y representación a la vez que los defaults.

## Secuencia de corrección y aceptación

1. **Estado y continuidad:** A01–A04, A09 y A16. Separar consumo, disponibilidad, decisiones y trabajo incompleto. Recuperar la solicitud exacta después de una autorización válida y reconciliar la WorkUnit existente.
2. **Operación completa desde la UI:** A05–A08 y A17. Evidencia accesible al revisor, políticas, checkpoints y excepciones concretas; aprobaciones externas revisables.
3. **Defaults y configuración:** aplicar A02 de forma aditiva, con herencia visible y sin modificar autorizaciones instaladas.
4. **Coherencia y navegación:** A10–A15. Estados de consulta, búsqueda, enlaces, nombres, idioma y acciones explícitas.

La aceptación debe incluir un recorrido nuevo y otro de recuperación en datos desechables: configurar Project/equipo/política/límites; crear una Task desde el objetivo y su contexto; inspeccionar y ejecutar el plan; recibir un hallazgo; corregir e integrar; verificar la evidencia exacta; responder una decisión; agotar y ampliar cada presupuesto; continuar sin duplicar trabajo. Incluir pruebas negativas de permisos y versiones.

El usuario debe poder completar esos recorridos desde la UI sin ejecutar REST, SQL o comandos. Debe conservar la opción de inspeccionar los detalles técnicos, pero no necesitarlos para descubrir qué hacer. Las pruebas de layout y de carga de rutas no sustituyen este recorrido funcional.

## Validación de esta auditoría

| Comprobación | Estado | Alcance |
| --- | --- | --- |
| Inventario de rutas, componentes, hooks y contratos | PASS | Inspección del código de `fe17a8ab`; no garantiza ausencia de defectos fuera de los casos examinados. |
| Lecturas autenticadas de Task, coordinación, límites, decisiones, P1, Agents, Project/defaults/media y Operations | PASS | GET exclusivamente; contrastadas con lecturas SQLite `query_only`. |
| Capturas del propietario | PASS como evidencia aportada | Demuestran el estado visible de esa Task; no son un recorrido automatizado de la UI. |
| Suite completa de componentes | NOT RUN completa | El intento directo no tenía dependencias en el worktree. El intento aislado con dependencias instaladas y lockfile idéntico se interrumpió sin resultados utilizables. |
| Comprobaciones focalizadas de componentes | PASS, 133 tests en 10 archivos | Límites, decisiones humanas, journey y siguiente paso, WorkUnits, revisión humana, acciones de PR, Operations y formulario de Repo. Ejecución aislada con un worker, sin servidor ni proveedores. Los tests existentes no prueban las funciones ausentes ni sustituyen el recorrido de aceptación propuesto. |
| Navegación real, teclado, móvil, zoom y contraste | NOT RUN | CUA devolvió cero navegadores y cero apps. No se declara aceptación visual o accesible global. |
| Rust, cambios de producto, reinicio y acciones sobre FP-003 | NOT RUN | La petición actual es auditar antes de corregir. |

La evidencia local está en `/tmp/forge-ui-audit-20261210/`: `live-snapshot.json`, copia de `web/` y `focused-unit-results.json`. La copia reutiliza las dependencias ya instaladas del checkout principal; los tres lockfiles comparados tienen SHA-256 `2f090da599dce4a447b542270ee16729be7fcffdea2cca7a5b9ac6a6b92cb4ac`. No se instalaron paquetes ni se modificó el lockfile.

La ejecución focalizada usó `node .../web/node_modules/vitest/vitest.mjs run --root /tmp/forge-ui-audit-20261210/web --maxWorkers=1 --exclude 'e2e/**' --reporter=json --outputFile=/tmp/forge-ui-audit-20261210/focused-unit-results.json`, con diez archivos seleccionados. Vitest devolvió exit 0 y 133 assertions aprobadas, cero fallidas o pendientes.

## Referencias de código

Las referencias fijan el commit inspeccionado; no dependen de que el checkout principal permanezca en 0.9.2.

[S01]: https://github.com/AlRos14/forge/blob/fe17a8abdb0845e164de66f8e1a5b7f0d84d9571/crates/services/src/task_coordination/range_review.rs#L1605
[S02]: https://github.com/AlRos14/forge/blob/fe17a8abdb0845e164de66f8e1a5b7f0d84d9571/crates/services/src/task_autonomy.rs#L135
[S03]: https://github.com/AlRos14/forge/blob/fe17a8abdb0845e164de66f8e1a5b7f0d84d9571/web/src/components/task-detail/task-coordination-status.ts#L262
[S04]: https://github.com/AlRos14/forge/blob/fe17a8abdb0845e164de66f8e1a5b7f0d84d9571/crates/db/migrations/V163__task_autonomy_limits.sql#L1
[S05]: https://github.com/AlRos14/forge/blob/fe17a8abdb0845e164de66f8e1a5b7f0d84d9571/web/src/components/task-detail/task-autonomy-limits.tsx#L11
[S06]: https://github.com/AlRos14/forge/blob/fe17a8abdb0845e164de66f8e1a5b7f0d84d9571/web/src/components/task-detail/task-journey-panel.tsx#L266
[S07]: https://github.com/AlRos14/forge/blob/fe17a8abdb0845e164de66f8e1a5b7f0d84d9571/web/src/components/task-detail/task-human-decisions-panel.tsx#L698
[S08]: https://github.com/AlRos14/forge/blob/fe17a8abdb0845e164de66f8e1a5b7f0d84d9571/web/src/components/task-detail/task-artifacts-panel.tsx#L1
[S09]: https://github.com/AlRos14/forge/blob/fe17a8abdb0845e164de66f8e1a5b7f0d84d9571/web/src/components/task-detail/task-work-management.tsx#L374
[S10]: https://github.com/AlRos14/forge/blob/fe17a8abdb0845e164de66f8e1a5b7f0d84d9571/crates/services/src/review_range/scheduler.rs#L1424
[S11]: https://github.com/AlRos14/forge/blob/fe17a8abdb0845e164de66f8e1a5b7f0d84d9571/docs/api.md#L234
[S12]: https://github.com/AlRos14/forge/blob/fe17a8abdb0845e164de66f8e1a5b7f0d84d9571/web/src/components/task-detail/task-review-coverage-panel.tsx#L19
[S13]: https://github.com/AlRos14/forge/blob/fe17a8abdb0845e164de66f8e1a5b7f0d84d9571/web/src/components/task-detail/task-pr-actions-panel.tsx#L79
[S14]: https://github.com/AlRos14/forge/blob/fe17a8abdb0845e164de66f8e1a5b7f0d84d9571/web/src/features/task-roles/ActorIdentity.tsx#L11
[S15]: https://github.com/AlRos14/forge/blob/fe17a8abdb0845e164de66f8e1a5b7f0d84d9571/web/src/pages/TaskDetailPage.tsx#L164
[S16]: https://github.com/AlRos14/forge/blob/fe17a8abdb0845e164de66f8e1a5b7f0d84d9571/web/src/pages/OperationsPage.tsx#L109
[S17]: https://github.com/AlRos14/forge/blob/fe17a8abdb0845e164de66f8e1a5b7f0d84d9571/web/src/router.tsx#L323
[S18]: https://github.com/AlRos14/forge/blob/fe17a8abdb0845e164de66f8e1a5b7f0d84d9571/web/src/components/command-palette.tsx#L48
[S19]: https://github.com/AlRos14/forge/blob/fe17a8abdb0845e164de66f8e1a5b7f0d84d9571/web/src/components/task-detail/task-repository-panel.tsx#L45
[S20]: https://github.com/AlRos14/forge/blob/fe17a8abdb0845e164de66f8e1a5b7f0d84d9571/crates/services/src/task_failure_retry.rs#L73
