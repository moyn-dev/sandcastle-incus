package incusx

import (
	"context"

	"github.com/gorilla/websocket"
	incus "github.com/lxc/incus/v6/client"
	"github.com/lxc/incus/v6/shared/api"
)

type fakeOperation struct{}

func (fakeOperation) AddHandler(func(api.Operation)) (*incus.EventTarget, error) { return nil, nil }
func (fakeOperation) Cancel() error                                              { return nil }
func (fakeOperation) Get() api.Operation                                         { return api.Operation{} }
func (fakeOperation) GetWebsocket(string) (*websocket.Conn, error)               { return nil, nil }
func (fakeOperation) RemoveHandler(*incus.EventTarget) error                     { return nil }
func (fakeOperation) Refresh() error                                             { return nil }
func (fakeOperation) Wait() error                                                { return nil }
func (fakeOperation) WaitContext(context.Context) error                          { return nil }

type failedOperation struct {
	fakeOperation
	err error
}

func (o failedOperation) Wait() error                       { return o.err }
func (o failedOperation) WaitContext(context.Context) error { return o.err }

type fakeRemoteOperation struct{}

func (fakeRemoteOperation) AddHandler(func(api.Operation)) (*incus.EventTarget, error) {
	return nil, nil
}
func (fakeRemoteOperation) CancelTarget() error                { return nil }
func (fakeRemoteOperation) GetTarget() (*api.Operation, error) { return &api.Operation{}, nil }
func (fakeRemoteOperation) Wait() error                        { return nil }

// hungOperation is an exec that never ends by itself.
type hungOperation struct {
	fakeOperation
	cancelled *bool
}

func (o hungOperation) WaitContext(ctx context.Context) error {
	<-ctx.Done()
	return ctx.Err()
}

func (o hungOperation) Cancel() error {
	*o.cancelled = true
	return nil
}

// exitedOperation is an exec that ended with an exit code.
type exitedOperation struct {
	fakeOperation
	code int
}

func (o exitedOperation) Get() api.Operation {
	return api.Operation{Metadata: map[string]any{"return": float64(o.code)}}
}
