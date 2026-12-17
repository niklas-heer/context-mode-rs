package org.lumen.loyalty;

import java.time.Clock;
import java.util.Optional;

/** Awards points once per order, also when the message broker delivers an order twice. */
public final class PointsLedger {
    private final PointsRepository repository;
    private final Clock clock;

    public PointsLedger(PointsRepository repository, Clock clock) {
        this.repository = repository;
        this.clock = clock;
    }

    public Optional<Award> awardForOrder(Order order) {
        if (repository.existsByOrderId(order.id())) {
            return Optional.empty();
        }
        int points = Math.toIntExact(order.totalCents() / 100L);
        if (order.customer().tier() == Tier.PLATINUM) {
            points *= 3;
        }
        return Optional.of(repository.save(new Award(order.id(), points, clock.instant())));
    }
}
