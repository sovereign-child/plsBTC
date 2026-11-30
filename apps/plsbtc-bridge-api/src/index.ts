import "dotenv/config"
import cors from "cors"
import express from "express"
import { loadConfig } from "./config.js"
import { BridgeApiError } from "./errors.js"
import { log, requestLogger } from "./logger.js"
import { httpRequestMiddleware, renderMetrics } from "./prometheus.js"
import { createRateLimiter } from "./rate-limit.js"
import { createBridgeService } from "./service.js"
import { createStore } from "./store.js"
import { verifyGuardianHeartbeatAuth } from "./guardian-auth.js"
import {
  parseDepositInitRequest,
  parseGuardianHeartbeatRequest,
  parseIdParam,
  parseRedemptionInitRequest,
} from "./validation.js"

const app = express()
const config = loadConfig()
const store = createStore()
const service = createBridgeService(config, store)

// Flush store to disk on shutdown
const gracefulShutdown = () => {
  log.info("shutting down, flushing store")
  store.flush()
  process.exit(0)
}
process.on("SIGTERM", gracefulShutdown)
process.on("SIGINT", gracefulShutdown)

const port = config.port
const allowedOrigin = config.corsOrigin

app.set("trust proxy", 1)
app.use(express.json())
app.use(
  cors({
    origin: allowedOrigin === "*" ? true : allowedOrigin,
  })
)
app.use(requestLogger())
app.use(httpRequestMiddleware())
app.use(
  createRateLimiter({
    windowMs: config.rateLimitWindowMs,
    maxRequests: config.rateLimitMaxRequests,
  })
)

app.get("/health", (_req, res) => {
  const guardians = service.getGuardianStatus()
  const runtime = service.getRuntimeMetrics()

  res.json({
    ok: true,
    mode: config.mode,
    service: "plsbtc-bridge-api",
    guardians,
    runtime,
    upstream: {
      timeoutMs: config.upstreamTimeoutMs,
      maxRetries: config.upstreamMaxRetries,
      retryBaseMs: config.upstreamRetryBaseMs,
      circuitFailureThreshold: config.upstreamCircuitFailureThreshold,
      circuitOpenMs: config.upstreamCircuitOpenMs,
    },
    timestamp: new Date().toISOString(),
  })
})

app.get("/metrics", (_req, res) => {
  const runtime = service.getRuntimeMetrics()
  const guardians = service.getGuardianStatus()
  const body = renderMetrics(runtime, guardians, config.mode)
  res.setHeader("content-type", "text/plain; version=0.0.4; charset=utf-8")
  res.send(body)
})

app.post("/guardians/heartbeat", async (req, res) => {
  try {
    const request = parseGuardianHeartbeatRequest(req.body)

    if (config.guardianAuthEnabled) {
      const authedId = verifyGuardianHeartbeatAuth(
        {
          id: req.header("x-guardian-id"),
          timestamp: req.header("x-guardian-timestamp"),
          signature: req.header("x-guardian-signature"),
        },
        {
          keys: config.guardianKeys,
          maxSkewMs: config.guardianAuthMaxSkewMs,
          now: Date.now(),
        }
      )
      if (authedId !== request.guardianId) {
        throw new BridgeApiError({
          statusCode: 401,
          code: "guardian_id_mismatch",
          message: "x-guardian-id header does not match the request body guardianId",
        })
      }
    }

    const response = await service.heartbeatGuardian(request)
    res.status(200).json(response)
  } catch (error) {
    sendError(res, error, 400)
  }
})

app.get("/guardians/status", (_req, res) => {
  res.json(service.getGuardianStatus())
})

const sendError = (res: express.Response, error: unknown, fallbackStatus: number): void => {
  if (error instanceof BridgeApiError) {
    if (error.retryAfterMs && error.retryAfterMs > 0) {
      res.setHeader("retry-after", Math.ceil(error.retryAfterMs / 1000).toString())
    }

    res.status(error.statusCode).json({
      error: error.message,
      code: error.code,
      details: error.details,
    })
    return
  }

  res.status(fallbackStatus).json({
    error: error instanceof Error ? error.message : "Unhandled error",
    code: "internal_error",
  })
}

app.post("/deposits/init", async (req, res) => {
  try {
    const request = parseDepositInitRequest(req.body)
    const response = await service.initDeposit(request)
    res.status(201).json(response)
  } catch (error) {
    sendError(res, error, 400)
  }
})

app.get("/deposits/:depositId", async (req, res) => {
  try {
    const depositId = parseIdParam(req.params.depositId, "depositId")
    const response = await service.getDepositStatus(depositId)
    res.json(response)
  } catch (error) {
    sendError(res, error, 404)
  }
})

app.post("/redemptions/init", async (req, res) => {
  try {
    const request = parseRedemptionInitRequest(req.body)
    const response = await service.initRedemption(request)
    res.status(201).json(response)
  } catch (error) {
    sendError(res, error, 400)
  }
})

app.get("/redemptions/:redemptionId", async (req, res) => {
  try {
    const redemptionId = parseIdParam(req.params.redemptionId, "redemptionId")
    const response = await service.getRedemptionStatus(redemptionId)
    res.json(response)
  } catch (error) {
    sendError(res, error, 404)
  }
})

app.listen(port, () => {
  log.info("bridge api started", {
    port,
    mode: config.mode,
    guardianAuthEnabled: config.guardianAuthEnabled,
  })
  if (!config.guardianAuthEnabled) {
    log.warn(
      "guardian heartbeat auth is DISABLED (no GUARDIAN_KEYS configured) — " +
        "anyone who can reach this port can report guardian liveness. " +
        "This is for local mock use only; set GUARDIAN_KEYS for any testnet/shared deployment."
    )
  }
})
