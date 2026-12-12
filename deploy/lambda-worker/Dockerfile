FROM public.ecr.aws/lambda/python:3.12

COPY requirements_lock.txt /tmp/requirements_lock.txt
RUN pip install --no-cache-dir -r /tmp/requirements_lock.txt

COPY python /var/task/python
COPY deploy/lambda-worker/handler.py /var/task/handler.py
COPY deploy/lambda-worker/worker.yaml /var/task/worker.yaml

ENV PYTHONPATH=/var/task/python \
    BATCHWRIGHT_WORKER_CONFIG=/var/task/worker.yaml

CMD ["handler.lambda_handler"]
