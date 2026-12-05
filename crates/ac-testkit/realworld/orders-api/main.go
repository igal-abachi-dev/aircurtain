// Orders API: the Go (chi) execution engine behind the TypeScript MCP gateway
// (../gateway.mjs) in aircurtain's real-world test (crates/ac-cli/tests/e2e_realworld.rs):
//
//	MCP v2 client -> aircurtain proxy -> TypeScript MCP gateway -> this service
//
// It holds no MCP or elicitation state: the gateway runs the confirmation round trip
// and calls here once, after the operator confirmed. What a real backend needs is here:
//
//   - Only the gateway may call it: a shared internal token (X-Internal-Token).
//   - The audit identity is the authenticated principal the gateway verified
//     (X-Principal), not the name typed into the confirmation form (confirmed_by).
//   - Mutations are idempotent (Idempotency-Key): a repeated confirmation returns the
//     first result and changes nothing; the same key with another body is refused.
//   - Domain errors are structured ({code, message}) with fitting HTTP statuses, and
//     every call is bounded by a timeout.
//
// Usage: orders-api [-listen 127.0.0.1:8081]
// Env: ORDERS_INTERNAL_TOKEN (required token; empty: no check, for local runs only).
// Prints LISTENING=<host:port> on stdout once it accepts connections (-listen with port
// 0 picks a free one).
package main

import (
	"context"
	"crypto/subtle"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"log"
	"net"
	"net/http"
	"os"
	"strings"
	"sync"
	"time"

	"github.com/go-chi/chi/v5"
	"github.com/go-chi/chi/v5/middleware"
	"golang.org/x/sync/errgroup"
)

// Customer matches the gateway's Zod schema: Phone is optional (omitempty pointer ->
// z.string().optional()).
type Customer struct {
	ID         string  `json:"id"`
	Name       string  `json:"name"`
	Email      string  `json:"email"`
	Region     string  `json:"region"`
	Phone      *string `json:"phone,omitempty"`
	OpenOrders int     `json:"open_orders"`
}

type searchRequest struct {
	Email  string  `json:"email"`
	Region *string `json:"region,omitempty"`
}

type orderRequest struct {
	CustomerEmail string `json:"customer_email"`
	ConfirmedBy   string `json:"confirmed_by"`
}

type orderResult struct {
	Status      string   `json:"status"`
	Customer    string   `json:"customer"`
	Orders      []string `json:"orders"`
	ConfirmedBy string   `json:"confirmed_by"`
	Principal   string   `json:"principal"`
	// True when this answers a repeated Idempotency-Key: nothing changed this time.
	Replayed bool `json:"replayed"`
}

type auditEntry struct {
	Action      string    `json:"action"`
	Principal   string    `json:"principal"`
	ConfirmedBy string    `json:"confirmed_by"`
	Customer    string    `json:"customer"`
	Key         string    `json:"idempotency_key"`
	At          time.Time `json:"at"`
}

type apiError struct {
	Code    string `json:"code"`
	Message string `json:"message"`
}

type idempotent struct {
	body   orderRequest
	action string
	result orderResult
}

type store struct {
	mu        sync.Mutex
	customers map[string]*Customer
	orders    map[string][]string
	done      map[string]idempotent
	audit     []auditEntry
}

func strPtr(s string) *string { return &s }

func newStore() *store {
	return &store{
		customers: map[string]*Customer{
			"ada@example.com": {ID: "c-1", Name: "Ada", Email: "ada@example.com", Region: "eu", OpenOrders: 2},
			"lin@example.com": {ID: "c-2", Name: "Lin", Email: "lin@example.com", Region: "us", Phone: strPtr("+1-555-0100"), OpenOrders: 0},
		},
		orders: map[string][]string{
			"ada@example.com": {"o-1001", "o-1002"},
		},
		done: map[string]idempotent{},
	}
}

func writeJSON(w http.ResponseWriter, status int, v any) {
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(status)
	_ = json.NewEncoder(w).Encode(v)
}

func fail(w http.ResponseWriter, status int, code, message string) {
	writeJSON(w, status, apiError{Code: code, Message: message})
}

// internalOnly admits the gateway alone; the principal header is what it verified.
func internalOnly(token string) func(http.Handler) http.Handler {
	return func(next http.Handler) http.Handler {
		return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			got := r.Header.Get("X-Internal-Token")
			if token != "" && subtle.ConstantTimeCompare([]byte(got), []byte(token)) != 1 {
				fail(w, http.StatusUnauthorized, "UNAUTHORIZED", "internal callers only")
				return
			}
			next.ServeHTTP(w, r)
		})
	}
}

func main() {
	listen := flag.String("listen", "127.0.0.1:8081", "address to listen on")
	flag.Parse()
	log.SetOutput(os.Stderr)

	s := newStore()
	r := chi.NewRouter()
	r.Use(middleware.Recoverer)
	r.Use(middleware.Timeout(2 * time.Second)) // the SLA bound of one tool call
	r.Get("/healthz", func(w http.ResponseWriter, _ *http.Request) {
		writeJSON(w, http.StatusOK, map[string]string{"status": "ok"})
	})
	r.Route("/internal/v1", func(r chi.Router) {
		r.Use(internalOnly(os.Getenv("ORDERS_INTERNAL_TOKEN")))
		r.Post("/customers/search", s.findCustomer)
		r.Post("/orders/expedite", s.mutateOrders("expedite"))
		r.Post("/orders/cancel", s.mutateOrders("cancel"))
		r.Get("/audit", s.auditLog)
	})

	ln, err := net.Listen("tcp", *listen)
	if err != nil {
		log.Fatalf("listen %s: %v", *listen, err)
	}
	srv := &http.Server{
		Handler:           r,
		ReadHeaderTimeout: 2 * time.Second,
		IdleTimeout:       90 * time.Second, // the gateway keeps connections alive
	}
	fmt.Printf("LISTENING=%s\n", ln.Addr())
	log.Printf("orders-api listening on %s", ln.Addr())
	log.Fatal(srv.Serve(ln))
}

func (s *store) findCustomer(w http.ResponseWriter, r *http.Request) {
	var req searchRequest
	if err := json.NewDecoder(r.Body).Decode(&req); err != nil {
		fail(w, http.StatusBadRequest, "INVALID_JSON", "invalid request body")
		return
	}
	email := strings.ToLower(strings.TrimSpace(req.Email))
	s.mu.Lock()
	c, ok := s.customers[email]
	var found Customer
	if ok {
		found = *c
	}
	s.mu.Unlock()
	if !ok || (req.Region != nil && *req.Region != found.Region) {
		fail(w, http.StatusNotFound, "CUSTOMER_NOT_FOUND", "no customer with email "+req.Email)
		return
	}
	writeJSON(w, http.StatusOK, found)
}

// mutateOrders expedites or cancels a customer's open orders, once per Idempotency-Key.
func (s *store) mutateOrders(action string) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		key := r.Header.Get("Idempotency-Key")
		principal := r.Header.Get("X-Principal")
		if key == "" || principal == "" {
			fail(w, http.StatusBadRequest, "MISSING_HEADERS", "Idempotency-Key and X-Principal are required")
			return
		}
		var req orderRequest
		if err := json.NewDecoder(r.Body).Decode(&req); err != nil || req.ConfirmedBy == "" {
			fail(w, http.StatusBadRequest, "INVALID_JSON", "customer_email and confirmed_by are required")
			return
		}
		req.CustomerEmail = strings.ToLower(strings.TrimSpace(req.CustomerEmail))

		s.mu.Lock()
		if prior, seen := s.done[key]; seen {
			s.mu.Unlock()
			if prior.body != req || prior.action != action {
				fail(w, http.StatusUnprocessableEntity, "IDEMPOTENCY_KEY_REUSED", "this key was used for another request")
				return
			}
			again := prior.result
			again.Replayed = true
			writeJSON(w, http.StatusOK, again)
			return
		}
		c, ok := s.customers[req.CustomerEmail]
		open := 0
		if ok {
			open = c.OpenOrders
		}
		s.mu.Unlock()
		if !ok {
			fail(w, http.StatusNotFound, "CUSTOMER_NOT_FOUND", "no customer with email "+req.CustomerEmail)
			return
		}
		if open == 0 {
			fail(w, http.StatusConflict, "NO_OPEN_ORDERS", req.CustomerEmail+" has no open orders")
			return
		}

		// The downstream checks run concurrently and share the request's deadline.
		g, ctx := errgroup.WithContext(r.Context())
		g.Go(func() error { return downstream(ctx, "erp", 4*time.Millisecond) })
		g.Go(func() error { return downstream(ctx, "warehouse", 5*time.Millisecond) })
		if err := g.Wait(); err != nil {
			fail(w, http.StatusConflict, "WAREHOUSE_LOCKED", err.Error())
			return
		}

		s.mu.Lock()
		defer s.mu.Unlock()
		if prior, seen := s.done[key]; seen { // a concurrent duplicate won the race
			again := prior.result
			again.Replayed = true
			writeJSON(w, http.StatusOK, again)
			return
		}
		status := map[string]string{"expedite": "expedited", "cancel": "cancelled"}[action]
		result := orderResult{
			Status:      status,
			Customer:    req.CustomerEmail,
			Orders:      append([]string(nil), s.orders[req.CustomerEmail]...),
			ConfirmedBy: req.ConfirmedBy,
			Principal:   principal,
		}
		if action == "cancel" {
			s.customers[req.CustomerEmail].OpenOrders = 0
		}
		s.done[key] = idempotent{body: req, action: action, result: result}
		s.audit = append(s.audit, auditEntry{
			Action:      action,
			Principal:   principal,
			ConfirmedBy: req.ConfirmedBy,
			Customer:    req.CustomerEmail,
			Key:         key,
			At:          time.Now().UTC(),
		})
		writeJSON(w, http.StatusOK, result)
	}
}

// auditLog lists every mutation, in order: one entry per change actually made.
func (s *store) auditLog(w http.ResponseWriter, _ *http.Request) {
	s.mu.Lock()
	defer s.mu.Unlock()
	writeJSON(w, http.StatusOK, map[string]any{"mutations": s.audit})
}

func downstream(ctx context.Context, name string, latency time.Duration) error {
	select {
	case <-time.After(latency):
		return nil
	case <-ctx.Done():
		return errors.New(name + ": upstream timeout")
	}
}
