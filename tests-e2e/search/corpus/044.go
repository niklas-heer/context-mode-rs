package crawl

import (
	"context"
	"sync"
)

// Pool runs jobs with a fixed number of workers and stops all of them after the first error.
type Pool struct {
	workers int
	jobs    chan Job
	once    sync.Once
	err     error
	cancel  context.CancelFunc
}

func (p *Pool) drain(ctx context.Context, wg *sync.WaitGroup) {
	defer wg.Done()
	for {
		select {
		case <-ctx.Done():
			return
		case job, open := <-p.jobs:
			if !open {
				return
			}
			if err := job.Fetch(ctx); err != nil {
				p.once.Do(func() { p.err = err; p.cancel() })
			}
		}
	}
}
